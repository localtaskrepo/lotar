use crate::common::git::{git_with, init_repo};
use jiff::Timestamp;
use lotar::utils::time;
use serde_json::Value;

// --- Shared helper functions for stats git-related tests ---
fn write_file(root: &std::path::Path, rel: &str, content: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, content).unwrap();
}

fn normalize_status_key(value: &str) -> String {
    value.to_ascii_lowercase().replace(['_', '-', ' '], "")
}

fn add_and_commit(repo: &std::path::Path, rel: &str, author: (&str, &str), date_rfc3339: &str, message: &str) {
    git_with(repo, &["add", rel], &[]);
    let envs = [
        ("GIT_AUTHOR_NAME", author.0),
        ("GIT_AUTHOR_EMAIL", author.1),
        ("GIT_COMMITTER_NAME", author.0),
        ("GIT_COMMITTER_EMAIL", author.1),
        ("GIT_AUTHOR_DATE", date_rfc3339),
        ("GIT_COMMITTER_DATE", date_rfc3339),
    ];
    git_with(repo, &["commit", "-m", message], &envs);
}

// --- Merged from stats_time_in_status_git_test.rs ---

/// Tests that need a real Git repository (see `common::require_git`).
/// The `git_required` module path is what the gitless nextest profile
/// excludes when the runtime Git capability probe fails (DEV-79).
mod git_required {
    use super::*;

    #[test]
    fn stats_time_in_status_basic_window() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let root = temp.path();
        init_repo(&temp);

        // Setup project and task
        write_file(root, ".tasks/TEST/config.yml", "project_name: TEST\n");
        // Initial commit at 2025-08-01T10:00Z - status TODO
        write_file(root, ".tasks/TEST/1.yml", "title: One\nstatus: Todo\npriority: Medium\ncreated: 2025-08-01T10:00:00Z\nmodified: 2025-08-01T10:00:00Z\n");
        add_and_commit(root, ".tasks/TEST/1.yml", ("Alice", "alice@example.com"), "2025-08-01T10:00:00Z", "add 1");

        // Move to IN_PROGRESS at 2025-08-10T09:00Z
        write_file(
            root,
            ".tasks/TEST/1.yml",
            "title: One\nstatus: InProgress\npriority: Medium\ncreated: 2025-08-01T10:00:00Z\nmodified: 2025-08-10T09:00:00Z\n",
        );
        add_and_commit(root, ".tasks/TEST/1.yml", ("Bob", "bob@example.com"), "2025-08-10T09:00:00Z", "progress");

        // Move to DONE at 2025-08-17T12:00Z
        write_file(root, ".tasks/TEST/1.yml", "title: One\nstatus: Done\npriority: Medium\ncreated: 2025-08-01T10:00:00Z\nmodified: 2025-08-17T12:00:00Z\n");
        add_and_commit(root, ".tasks/TEST/1.yml", ("Alice", "alice@example.com"), "2025-08-17T12:00:00Z", "done");

        // Query time-in-status in a window up to 2025-08-18T00:00Z (global scope)
        let output = crate::common::lotar_cmd()
            .unwrap()
            .current_dir(root)
            .args(["--format", "json", "stats", "time-in-status", "--since", "2025-08-01T00:00:00Z", "--until", "2025-08-18T00:00:00Z", "--global"])
            .output()
            .unwrap();
        assert!(output.status.success(), "stats time-in-status failed: {}", String::from_utf8_lossy(&output.stderr));

        let v: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(v["status"], "ok");
        let items = v["items"].as_array().unwrap();
        assert!(!items.is_empty());
        // Find TEST-1
        let my = items.iter().find(|it| it["id"].as_str() == Some("TEST-1")).expect("missing TEST-1 in results");

        let rows = my["items"].as_array().unwrap();
        let get_secs = |name: &str| -> i64 {
            let expect_key = normalize_status_key(name);
            rows.iter()
                .find(|r| r["status"].as_str().map(|status| normalize_status_key(status) == expect_key).unwrap_or(false))
                .and_then(|r| r["seconds"].as_i64())
                .unwrap_or(0)
        };

        // Expected seconds
        assert_eq!(get_secs("TODO"), 774_000);
        assert_eq!(get_secs("IN_PROGRESS"), 615_600);
        assert_eq!(get_secs("DONE"), 43_200);
    }

    // --- Merged from stats_time_in_status_single_task_test.rs ---
    #[test]
    fn stats_time_in_status_single_task() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let root = temp.path();
        init_repo(&temp);

        // Setup project and task
        write_file(root, ".tasks/TEST/config.yml", "project_name: TEST\n");
        // Initial commit at 2025-08-01T10:00Z - status Todo (PascalCase)
        write_file(root, ".tasks/TEST/1.yml", "title: One\nstatus: Todo\npriority: Medium\ncreated: 2025-08-01T10:00:00Z\nmodified: 2025-08-01T10:00:00Z\n");
        add_and_commit(root, ".tasks/TEST/1.yml", ("Alice", "alice@example.com"), "2025-08-01T10:00:00Z", "add 1");

        // Move to IN_PROGRESS at 2025-08-10T09:00Z
        write_file(
            root,
            ".tasks/TEST/1.yml",
            "title: One\nstatus: InProgress\npriority: Medium\ncreated: 2025-08-01T10:00:00Z\nmodified: 2025-08-10T09:00:00Z\n",
        );
        add_and_commit(root, ".tasks/TEST/1.yml", ("Bob", "bob@example.com"), "2025-08-10T09:00:00Z", "progress");

        // Move to DONE at 2025-08-17T12:00Z
        write_file(root, ".tasks/TEST/1.yml", "title: One\nstatus: Done\npriority: Medium\ncreated: 2025-08-01T10:00:00Z\nmodified: 2025-08-17T12:00:00Z\n");
        add_and_commit(root, ".tasks/TEST/1.yml", ("Alice", "alice@example.com"), "2025-08-17T12:00:00Z", "done");

        // Query per-ticket time-in-status
        let output = crate::common::lotar_cmd()
            .unwrap()
            .current_dir(root)
            .args(["--format", "json", "stats", "status", "TEST-1", "--time-in-status", "--since", "2025-08-01T00:00:00Z", "--until", "2025-08-18T00:00:00Z"])
            .output()
            .unwrap();
        assert!(output.status.success(), "stats status --time-in-status failed: {}", String::from_utf8_lossy(&output.stderr));

        let v: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(v["status"], "ok");
        let items = v["items"].as_array().unwrap();
        assert!(!items.is_empty());
        let row = &items[0];
        assert_eq!(row["id"].as_str(), Some("TEST-1"));
        let rows = row["items"].as_array().unwrap();
        let get_secs = |name: &str| -> i64 {
            let expect_key = normalize_status_key(name);
            rows.iter()
                .find(|r| r["status"].as_str().map(|status| normalize_status_key(status) == expect_key).unwrap_or(false))
                .and_then(|r| r["seconds"].as_i64())
                .unwrap_or(0)
        };
        assert_eq!(get_secs("TODO"), 774_000);
        assert_eq!(get_secs("IN_PROGRESS"), 615_600);
        assert_eq!(get_secs("DONE"), 43_200);
    }

    // --- Merged from stats_effort_transitions_window_test.rs ---
    #[test]
    fn stats_effort_with_transitions_window_filters_tasks() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let root = temp.path();
        init_repo(&temp);

        // Project config
        write_file(root, ".tasks/TEST/config.yml", "project_name: TEST\n");

        // TEST-1: transitions to IN_PROGRESS within window (2025-08-12)
        write_file(
            root,
            ".tasks/TEST/1.yml",
            "title: One\nassignee: Alice\nstatus: TODO\npriority: MEDIUM\neffort: 4h\ncreated: 2025-08-10T10:00:00Z\nmodified: 2025-08-10T10:00:00Z\n",
        );
        add_and_commit(root, ".tasks/TEST/1.yml", ("Alice", "alice@example.com"), "2025-08-10T10:00:00Z", "add 1");
        // Change status to IN_PROGRESS inside window; keep effort
        write_file(
            root,
            ".tasks/TEST/1.yml",
            "title: One\nassignee: Alice\nstatus: IN_PROGRESS\npriority: MEDIUM\neffort: 4h\ncreated: 2025-08-10T10:00:00Z\nmodified: 2025-08-12T09:00:00Z\n",
        );
        add_and_commit(root, ".tasks/TEST/1.yml", ("Bob", "bob@example.com"), "2025-08-12T09:00:00Z", "move to in_progress");
        // Later change to DONE (outside the query until)
        write_file(
            root,
            ".tasks/TEST/1.yml",
            "title: One\nassignee: Alice\nstatus: DONE\npriority: MEDIUM\neffort: 4h\ncreated: 2025-08-10T10:00:00Z\nmodified: 2025-08-16T12:00:00Z\n",
        );
        add_and_commit(root, ".tasks/TEST/1.yml", ("Alice", "alice@example.com"), "2025-08-16T12:00:00Z", "done 1");

        // TEST-2: transitions to IN_PROGRESS before window (should be excluded)
        write_file(
            root,
            ".tasks/TEST/2.yml",
            "title: Two\nassignee: Bob\nstatus: TODO\npriority: LOW\neffort: 2h\ncreated: 2025-08-05T11:00:00Z\nmodified: 2025-08-05T11:00:00Z\n",
        );
        add_and_commit(root, ".tasks/TEST/2.yml", ("Bob", "bob@example.com"), "2025-08-05T11:00:00Z", "add 2");
        write_file(
            root,
            ".tasks/TEST/2.yml",
            "title: Two\nassignee: Bob\nstatus: IN_PROGRESS\npriority: LOW\neffort: 2h\ncreated: 2025-08-05T11:00:00Z\nmodified: 2025-08-09T08:00:00Z\n",
        );
        add_and_commit(root, ".tasks/TEST/2.yml", ("Bob", "bob@example.com"), "2025-08-09T08:00:00Z", "move 2 to in_progress (before window)");

        // TEST-3: transitions to DONE inside window (filter asks for IN_PROGRESS, should be excluded)
        write_file(
            root,
            ".tasks/TEST/3.yml",
            "title: Three\nassignee: Carol\nstatus: TODO\npriority: LOW\neffort: 1h\ncreated: 2025-08-11T10:00:00Z\nmodified: 2025-08-11T10:00:00Z\n",
        );
        add_and_commit(root, ".tasks/TEST/3.yml", ("Carol", "carol@example.com"), "2025-08-11T10:00:00Z", "add 3");
        write_file(
            root,
            ".tasks/TEST/3.yml",
            "title: Three\nassignee: Carol\nstatus: DONE\npriority: LOW\neffort: 1h\ncreated: 2025-08-11T10:00:00Z\nmodified: 2025-08-12T10:00:00Z\n",
        );
        add_and_commit(root, ".tasks/TEST/3.yml", ("Carol", "carol@example.com"), "2025-08-12T10:00:00Z", "move 3 to done (inside window)");

        // Query: window that includes 2025-08-12 only, transitions to IN_PROGRESS
        let output = crate::common::lotar_cmd()
            .unwrap()
            .current_dir(root)
            .args([
                "--format",
                "json",
                "--log-level",
                "debug",
                "stats",
                "effort",
                "--by",
                "assignee",
                "--unit",
                "hours",
                "--since",
                "2025-08-11T00:00:00Z",
                "--until",
                "2025-08-13T00:00:00Z",
                "--transitions",
                "IN_PROGRESS",
                "--global",
            ])
            .output()
            .unwrap();

        assert!(output.status.success(), "stats effort with transitions failed");
        let v: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(v["status"], "ok");
        let items = v["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "expected exactly one matching group, got {items:?}");
        let hours = items[0]["hours"].as_f64().unwrap_or(0.0);
        assert!((3.99..=4.01).contains(&hours), "unexpected hours: {hours}");
        // DEV-1180: the transition internals go to the debug log on stderr,
        // not to a shared file under /tmp.
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("-> MATCH: id=TEST-1 transitioned into IN_PROGRESS"), "{stderr}");
    }

    /// Only OTH-1 (5h, zed) moved to Done in the window; DEMO-1 stayed Todo.
    fn workspace_with_one_done_in_oth() -> tempfile::TempDir {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let root = temp.path();
        init_repo(&temp);
        for (project, status, effort, assignee, date) in [
            ("DEMO", "Todo", "3h", "amy", "2025-08-10T10:00:00Z"),
            ("OTH", "Todo", "5h", "zed", "2025-08-10T11:00:00Z"),
            ("OTH", "Done", "5h", "zed", "2025-08-12T09:00:00Z"),
        ] {
            write_file(root, &format!(".tasks/{project}/config.yml"), &format!("project_name: {project}\n"));
            let task = format!(".tasks/{project}/1.yml");
            write_file(
                root,
                &task,
                &format!(
                    "title: One\nassignee: {assignee}\nstatus: {status}\npriority: Medium\neffort: {effort}\ncreated: 2025-08-10T10:00:00Z\nmodified: {date}\n"
                ),
            );
            add_and_commit(root, &task, ("Alice", "alice@example.com"), date, &format!("{project} {status}"));
        }
        temp
    }

    /// `stats effort --transitions Done` over the window, as JSON and as text.
    fn effort_moved_to_done(root: &std::path::Path, scope: &[&str]) -> (Value, String) {
        let run = |format: &str| {
            let output = crate::common::lotar_cmd()
                .unwrap()
                .current_dir(root)
                .args(["--format", format, "stats", "effort", "--transitions", "Done"])
                .args(["--since", "2025-08-11T00:00:00Z", "--until", "2025-08-13T00:00:00Z"])
                .args(scope)
                .output()
                .unwrap();
            assert!(output.status.success(), "{scope:?}: {}", String::from_utf8_lossy(&output.stderr));
            String::from_utf8(output.stdout).unwrap()
        };
        (serde_json::from_str(&run("json")).unwrap(), run("text"))
    }

    /// DEV-1604: no match in the scope stays empty instead of showing
    /// tickets of other projects or ones `--filter` excludes.
    #[test]
    fn stats_effort_transitions_without_a_match_is_empty() {
        let temp = workspace_with_one_done_in_oth();
        for scope in [["--project", "DEMO"].as_slice(), &["--global", "--filter", "assignee:nobody"], &["--project", "OTH", "--filter", "assignee:nobody"]] {
            let (json, text) = effort_moved_to_done(temp.path(), scope);
            assert_eq!(json["count"], 0, "{scope:?}: {json}");
            assert_eq!(json["items"], serde_json::json!([]), "{scope:?}: {json}");
            assert!(text.contains("No tasks with effort found."), "{scope:?}: {text}");
            assert!(!text.contains("zed"), "{scope:?}: {text}");
        }
    }

    #[test]
    fn stats_effort_transitions_counts_matches_in_every_scope() {
        let temp = workspace_with_one_done_in_oth();
        for scope in
            [["--project", "OTH"].as_slice(), &["--global"], &["--global", "--filter", "assignee:zed"], &["--project", "OTH", "--filter", "assignee:zed"]]
        {
            let (json, text) = effort_moved_to_done(temp.path(), scope);
            assert_eq!(json["count"], 1, "{scope:?}: {json}");
            assert_eq!(json["items"][0]["key"], "zed", "{scope:?}: {json}");
            assert_eq!(json["items"][0]["hours"], 5.0, "{scope:?}: {json}");
            assert_eq!(json["items"][0]["tasks"], 1, "{scope:?}: {json}");
            assert!(text.contains("5.00h  zed"), "{scope:?}: {text}");
        }
    }

    /// `stats effort --transitions <status>` over the window of the DEV-1784 tests.
    fn effort_transitions(root: &std::path::Path, format: &str, status: &str, scope: &[&str]) -> std::process::Output {
        crate::common::lotar_cmd()
            .unwrap()
            .current_dir(root)
            .args(["--format", format, "stats", "effort", "--transitions", status])
            .args(["--since", "2025-08-11T00:00:00Z", "--until", "2025-08-15T00:00:00Z"])
            .args(scope)
            .output()
            .unwrap()
    }

    /// DEV-1784: `done` found nothing where `Done` found the ticket.
    #[test]
    fn stats_effort_transitions_ignores_the_spelling_of_the_status() {
        let temp = workspace_with_one_done_in_oth();
        for status in ["Done", "done", "DONE"] {
            let out = effort_transitions(temp.path(), "text", status, &["--project", "OTH"]);
            assert!(out.status.success(), "{status}: {out:?}");
            assert!(String::from_utf8_lossy(&out.stdout).contains("5.00h  zed"), "{status}: {out:?}");
        }
    }

    /// DEV-1784: `done` rewritten to `Done` in the window is no transition.
    #[test]
    fn stats_effort_transitions_skips_a_change_of_spelling() {
        let temp = workspace_with_one_done_in_oth();
        let task = ".tasks/DEMO/1.yml";
        let todo = std::fs::read_to_string(temp.path().join(task)).unwrap();
        for (status, date) in [("done", "2025-08-10T12:00:00Z"), ("Done", "2025-08-12T12:00:00Z")] {
            write_file(temp.path(), task, &todo.replace("status: Todo", &format!("status: {status}")));
            add_and_commit(temp.path(), task, ("Alice", "alice@example.com"), date, status);
        }
        let out = effort_transitions(temp.path(), "text", "Done", &["--project", "DEMO"]);
        assert!(out.status.success(), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stdout).contains("No tasks with effort found."), "{out:?}");
    }

    /// DEV-1784: a status no covered project configures is an error, also one
    /// that only the git history knows.
    #[test]
    fn stats_effort_transitions_refuses_an_unknown_status() {
        let temp = workspace_with_one_done_in_oth();
        write_file(temp.path(), ".tasks/DEMO/config.yml", "project_name: DEMO\nissue:\n  states: [Todo, Shipped]\n");
        write_file(temp.path(), ".tasks/OTH/config.yml", "project_name: OTH\nissue:\n  states: [Todo, Finished]\n");
        for (status, scope, valid) in [
            ("Dnoe", ["--project", "DEMO"].as_slice(), "Todo, Shipped"),
            ("Finished", &["--project", "DEMO"], "Todo, Shipped"),
            // OTH-1 went to Done before its configuration dropped that status.
            ("Done", &["--project", "OTH"], "Todo, Finished"),
            ("Done", &["--global"], ""),
            ("Dnoe", &["--global"], ""),
        ] {
            for format in ["text", "json"] {
                let out = effort_transitions(temp.path(), format, status, scope);
                assert_eq!(out.status.code(), Some(1), "{status} {scope:?}: {out:?}");
                let shown = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
                assert!(shown.contains(&format!("Status validation failed: Status '{status}' is not enabled")), "{scope:?}: {shown}");
                assert!(shown.contains(&format!("Valid statuses: {valid}")), "{scope:?}: {shown}");
                if scope == ["--global"] {
                    assert!(shown.contains("Shipped") && shown.contains("Finished"), "{shown}");
                    assert_eq!(shown.matches("Todo").count(), 1, "{shown}");
                }
            }
        }
        // Any covered project's status is accepted; none was reached.
        for (status, scope) in [("shipped", ["--project", "DEMO"].as_slice()), ("Shipped", &["--global"]), ("Finished", &["--global"])] {
            let out = effort_transitions(temp.path(), "text", status, scope);
            assert!(out.status.success(), "{status} {scope:?}: {out:?}");
            assert!(String::from_utf8_lossy(&out.stdout).contains("No tasks with effort found."), "{status} {scope:?}: {out:?}");
        }
    }

    /// DEV-1658: without `--transitions` the window was ignored, also a
    /// value that is no date.
    #[test]
    fn stats_effort_window_needs_transitions() {
        let temp = workspace_with_one_done_in_oth();
        let run =
            |args: &[&str]| crate::common::lotar_cmd().unwrap().current_dir(temp.path()).args(["stats", "effort", "--global"]).args(args).output().unwrap();
        for window in [["--since", "14d"].as_slice(), &["--until", "garbage"], &["--since", "2025-08-11", "--until", "2025-08-13"]] {
            let out = run(window);
            assert_eq!(out.status.code(), Some(1), "{window:?}: {out:?}");
            assert!(String::from_utf8_lossy(&out.stderr).contains("--transitions <STATUS>"), "{window:?}: {out:?}");
            assert!(!String::from_utf8_lossy(&out.stdout).contains("5.00h"), "{window:?}: {out:?}");
        }
        assert!(String::from_utf8_lossy(&run(&[]).stdout).contains("5.00h  zed"));

        // `--transitions` alone covers the last 30 days: DEMO-1 is done now, OTH-1 long ago.
        let task = ".tasks/DEMO/1.yml";
        let done = std::fs::read_to_string(temp.path().join(task)).unwrap().replace("status: Todo", "status: Done");
        write_file(temp.path(), task, &done);
        add_and_commit(temp.path(), task, ("Alice", "alice@example.com"), &jiff::Timestamp::now().to_string(), "DEMO Done");
        let out = run(&["--transitions", "Done"]);
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("3.00h  amy") && !text.contains("zed"), "{text}");
    }

    #[test]
    fn stats_changed_and_churn_and_authors() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let root = temp.path();
        init_repo(&temp);

        let now = Timestamp::now();
        let ts = |days| (now - time::days(days)).strftime("%Y-%m-%dT%H:%M:%SZ").to_string();
        let created_one = ts(60);
        let edit_one = ts(45);
        let created_two = ts(30);
        let edit_one_again = ts(15);

        // tasks directory and sample tasks
        write_file(root, ".tasks/TEST/config.yml", "project_name: TEST\n");
        write_file(
            root,
            ".tasks/TEST/1.yml",
            &format!(
                "title: One\nstatus: TODO\npriority: MEDIUM\ncreated: {created}\nmodified: {modified}\n",
                created = created_one.clone(),
                modified = created_one,
            ),
        );
        add_and_commit(root, ".tasks/TEST/1.yml", ("Alice", "alice@example.com"), &created_one, "add 1");

        // Modify 1
        write_file(
            root,
            ".tasks/TEST/1.yml",
            &format!(
                "title: One edited\nstatus: IN_PROGRESS\npriority: MEDIUM\ncreated: {created}\nmodified: {modified}\n",
                created = created_one,
                modified = edit_one,
            ),
        );
        add_and_commit(root, ".tasks/TEST/1.yml", ("Bob", "bob@example.com"), &edit_one, "edit 1");

        // Add 2
        write_file(
            root,
            ".tasks/TEST/2.yml",
            &format!(
                "title: Two\nstatus: TODO\npriority: LOW\ncreated: {created}\nmodified: {modified}\n",
                created = created_two.clone(),
                modified = created_two,
            ),
        );
        add_and_commit(root, ".tasks/TEST/2.yml", ("Alice", "alice@example.com"), &created_two, "add 2");

        // Another churn for 1
        write_file(
            root,
            ".tasks/TEST/1.yml",
            &format!(
                "title: One edited again\nstatus: IN_PROGRESS\npriority: MEDIUM\ncreated: {created}\nmodified: {modified}\n",
                created = created_one,
                modified = edit_one_again,
            ),
        );
        add_and_commit(root, ".tasks/TEST/1.yml", ("Alice", "alice@example.com"), &edit_one_again, "edit 1 again");

        // stats changed (global to avoid project scope mismatch)
        let output = crate::common::lotar_cmd()
            .unwrap()
            .current_dir(root)
            .args(["--format", "json", "stats", "changed", "--since", "120d", "--global"])
            .output()
            .unwrap();
        assert!(output.status.success(), "stats changed failed");
        let v: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(v["status"], "ok");
        let items = v["items"].as_array().unwrap();
        // Should include TEST-1 and TEST-2
        let ids: Vec<String> = items.iter().map(|i| i["id"].as_str().unwrap().to_string()).collect();
        assert!(ids.contains(&"TEST-1".to_string()));
        assert!(ids.contains(&"TEST-2".to_string()));

        // stats churn: TEST-1 should have the most commits (>=2 commits)
        // Use a 90-day window to ensure both commits land inside the range regardless of test execution time
        let output =
            crate::common::lotar_cmd().unwrap().current_dir(root).args(["--format", "json", "stats", "churn", "--since", "90d", "--global"]).output().unwrap();
        assert!(output.status.success(), "stats churn failed");
        let v: Value = serde_json::from_slice(&output.stdout).unwrap();
        let items = v["items"].as_array().unwrap();
        assert!(!items.is_empty());
        assert_eq!(items[0]["id"], "TEST-1");
        assert!(items[0]["commits"].as_u64().unwrap() >= 2);

        // stats authors: both Alice and Bob present; Alice has >= 2 commits
        let output = crate::common::lotar_cmd()
            .unwrap()
            .current_dir(root)
            .args(["--format", "json", "stats", "authors", "--since", "90d", "--global"])
            .output()
            .unwrap();
        assert!(output.status.success(), "stats authors failed");
        let v: Value = serde_json::from_slice(&output.stdout).unwrap();
        let items = v["items"].as_array().unwrap();
        let names: Vec<String> = items.iter().map(|i| i["author"].as_str().unwrap().to_string()).collect();
        assert!(names.contains(&"Alice".to_string()));
        assert!(names.contains(&"Bob".to_string()));

        // stats activity by day
        let output = crate::common::lotar_cmd()
            .unwrap()
            .current_dir(root)
            .args(["--format", "json", "stats", "activity", "--group-by", "day", "--since", "90d", "--global"])
            .output()
            .unwrap();
        assert!(output.status.success(), "stats activity day failed");
        let v: Value = serde_json::from_slice(&output.stdout).unwrap();
        let items = v["items"].as_array().unwrap();
        assert!(!items.is_empty());
        // Ensure keys look like YYYY-MM-DD
        assert!(items[0]["key"].as_str().unwrap().contains('-'));

        // stats activity by project
        let output = crate::common::lotar_cmd()
            .unwrap()
            .current_dir(root)
            .args(["--format", "json", "stats", "activity", "--group-by", "project", "--since", "90d", "--global"])
            .output()
            .unwrap();
        assert!(output.status.success(), "stats activity project failed");
        let v: Value = serde_json::from_slice(&output.stdout).unwrap();
        let items = v["items"].as_array().unwrap();
        let keys: Vec<String> = items.iter().map(|i| i["key"].as_str().unwrap().to_string()).collect();
        assert!(keys.contains(&"TEST".to_string()));
    }
}
