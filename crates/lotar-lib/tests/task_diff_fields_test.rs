use crate::common::git::{git_with, init_repo};
use predicates::prelude::*;
use serde_json::Value;

fn write_file(root: &std::path::Path, rel: &str, content: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, content).unwrap();
}

fn add_and_commit(repo: &std::path::Path, rel: &str, author: (&str, &str), date_rfc3339: &str, msg: &str) {
    git_with(repo, &["add", rel], &[]);
    let envs = [
        ("GIT_AUTHOR_NAME", author.0),
        ("GIT_AUTHOR_EMAIL", author.1),
        ("GIT_COMMITTER_NAME", author.0),
        ("GIT_COMMITTER_EMAIL", author.1),
        ("GIT_AUTHOR_DATE", date_rfc3339),
        ("GIT_COMMITTER_DATE", date_rfc3339),
    ];
    git_with(repo, &["commit", "-m", msg], &envs);
}

/// Tests that need a real Git repository (see `common::require_git`).
/// The `git_required` module path is what the gitless nextest profile
/// excludes when the runtime Git capability probe fails (DEV-79).
mod git_required {
    use super::*;

    #[test]
    fn task_diff_fields_reports_structured_changes() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let root = temp.path();
        init_repo(&temp);

        write_file(root, ".tasks/TEST/config.yml", "project_name: TEST\n");
        // Initial task
        write_file(root, ".tasks/TEST/2.yml", "title: Two\nstatus: TODO\ncreated: 2025-08-01T10:00:00Z\nmodified: 2025-08-01T10:00:00Z\n");
        add_and_commit(root, ".tasks/TEST/2.yml", ("A", "a@example.com"), "2025-08-01T10:00:00Z", "add 2");

        // Edit with tags and reporter
        write_file(
            root,
            ".tasks/TEST/2.yml",
            "title: Two\nstatus: TODO\ncreated: 2025-08-01T10:00:00Z\nmodified: 2025-08-02T09:00:00Z\ntags: [feat]\nreporter: alice\n",
        );
        add_and_commit(root, ".tasks/TEST/2.yml", ("B", "b@example.com"), "2025-08-02T09:00:00Z", "edit 2");

        // JSON structured fields diff on latest
        let out = crate::common::lotar_cmd().unwrap().current_dir(root).args(["--format", "json", "task", "diff", "TEST-2", "--fields"]).output().unwrap();
        assert!(out.status.success());
        eprintln!("STDOUT: {}", String::from_utf8_lossy(&out.stdout));
        // Debug: fetch history and snapshots first for visibility
        let out = crate::common::lotar_cmd().unwrap().current_dir(root).args(["--format", "json", "task", "history", "TEST-2", "-L", "5"]).output().unwrap();
        eprintln!("HISTORY: {}", String::from_utf8_lossy(&out.stdout));
        let hv: Value = serde_json::from_slice(&out.stdout).unwrap();
        let items = hv["items"].as_array().unwrap();
        let newest = items.first().unwrap()["commit"].as_str().unwrap();
        let oldest = items.last().unwrap()["commit"].as_str().unwrap();
        let out_new = crate::common::lotar_cmd().unwrap().current_dir(root).args(["--format", "json", "task", "at", "TEST-2", newest]).output().unwrap();
        eprintln!("AT newest: {}", String::from_utf8_lossy(&out_new.stdout));
        let out_old = crate::common::lotar_cmd().unwrap().current_dir(root).args(["--format", "json", "task", "at", "TEST-2", oldest]).output().unwrap();
        eprintln!("AT oldest: {}", String::from_utf8_lossy(&out_old.stdout));

        // Now parse the diff and do sanity checks
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["status"], "ok");
        let diff_out = crate::common::lotar_cmd().unwrap().current_dir(root).args(["--format", "json", "task", "diff", "TEST-2", "--fields"]).output().unwrap();
        let v: Value = serde_json::from_slice(&diff_out.stdout).unwrap();
        assert_eq!(v["action"], "task.diff");
        assert_eq!(v["mode"], "fields");
        let _ = v["diff"].as_object().expect("diff object");
    }

    #[test]
    fn task_diff_fields_text_output_is_human_readable() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let root = temp.path();
        init_repo(&temp);

        write_file(root, ".tasks/TEST/config.yml", "project_name: TEST\n");
        write_file(root, ".tasks/TEST/2.yml", "title: Two\nstatus: TODO\ncreated: 2025-08-01T10:00:00Z\nmodified: 2025-08-01T10:00:00Z\n");
        add_and_commit(root, ".tasks/TEST/2.yml", ("A", "a@example.com"), "2025-08-01T10:00:00Z", "add 2");

        write_file(
            root,
            ".tasks/TEST/2.yml",
            "title: Two\nstatus: TODO\ncreated: 2025-08-01T10:00:00Z\nmodified: 2025-08-02T09:00:00Z\ntags: [feat]\nreporter: alice\n",
        );
        add_and_commit(root, ".tasks/TEST/2.yml", ("B", "b@example.com"), "2025-08-02T09:00:00Z", "edit 2");

        crate::common::lotar_cmd()
            .unwrap()
            .current_dir(root)
            .args(["task", "diff", "TEST-2", "--fields"])
            .assert()
            .success()
            .stdout(predicate::str::contains("Field differences for TEST-2 @"))
            .stdout(predicate::str::contains("reporter:"))
            .stdout(predicate::str::contains("  - old: none"))
            .stdout(predicate::str::contains("  + new: alice"))
            .stdout(predicate::str::contains("tags:"))
            .stdout(predicate::str::contains("  + new: [feat]"));
    }

    fn diff_fields(root: &std::path::Path, format: &str, commit: &str) -> std::process::Output {
        crate::common::lotar_cmd()
            .unwrap()
            .current_dir(root)
            .args(["--format", format, "task", "diff", "TEST-2", "--fields", "--commit", commit])
            .output()
            .unwrap()
    }

    fn diff_json(root: &std::path::Path, commit: &str) -> Value {
        let out = diff_fields(root, "json", commit);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["diff"].clone()
    }

    fn head(root: &std::path::Path) -> String {
        let out = std::process::Command::new("git").current_dir(root).args(["rev-parse", "HEAD"]).output().unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    /// `--commit` shows what that commit changed, not its difference to the
    /// task's second-newest commit (DEV-1603).
    #[test]
    fn task_diff_fields_compares_a_commit_with_the_one_before_it() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let root = temp.path();
        init_repo(&temp);

        let task = |title: &str, priority: &str, extra: &str| {
            format!("title: {title}\nstatus: Todo\npriority: {priority}\ncreated: 2025-08-01T10:00:00Z\nmodified: 2025-08-01T10:00:00Z\n{extra}")
        };
        let commit = |rel: &str, content: &str, day: u8| {
            write_file(root, rel, content);
            add_and_commit(root, rel, ("A", "a@example.com"), &format!("2025-08-0{day}T10:00:00Z"), "change");
            head(root)
        };
        write_file(root, ".tasks/TEST/config.yml", "project_name: TEST\n");
        let created = commit(".tasks/TEST/2.yml", &task("First", "Medium", ""), 1);
        let titled = commit(".tasks/TEST/2.yml", &task("Second", "Medium", ""), 2);
        let unrelated = commit("README.md", "unrelated\n", 3);
        // The file moves to a subfolder in the commit that raises the priority.
        std::fs::create_dir_all(root.join(".tasks/TEST/sub")).unwrap();
        git_with(root, &["mv", ".tasks/TEST/2.yml", ".tasks/TEST/sub/2.yml"], &[]);
        let raised = commit(".tasks/TEST/sub/2.yml", &task("Second", "High", ""), 4);
        let assigned = commit(".tasks/TEST/sub/2.yml", &task("Second", "High", "assignee: bob\n"), 5);

        let title = serde_json::json!({"title": {"old": "First", "new": "Second"}});
        assert_eq!(diff_json(root, &titled), title);
        assert_eq!(diff_json(root, &titled[..8]), title, "short hash");
        assert_eq!(diff_json(root, "HEAD~3"), title, "revision name");
        assert_eq!(diff_json(root, &raised), serde_json::json!({"priority": {"old": "Medium", "new": "High"}}), "across the move");
        assert_eq!(diff_json(root, &assigned), serde_json::json!({"assignee": {"old": null, "new": "bob"}}));
        assert_eq!(diff_json(root, &created), serde_json::json!({}), "nothing before the first commit");

        let text = |commit: &str| String::from_utf8(diff_fields(root, "text", commit).stdout).unwrap();
        let shown = text(&titled[..8]);
        assert!(shown.contains("title:\n  - old: First\n  + new: Second"), "{shown}");
        assert!(!shown.contains("priority:"), "{shown}");
        assert_eq!(text(&created).trim(), "{}");

        let out = diff_fields(root, "text", &unrelated);
        assert!(!out.status.success());
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(error.contains("is not in the history of TEST-2") && error.contains("lotar task history TEST-2"), "{error}");
    }

    /// DEV-1916.
    #[test]
    fn task_diff_fields_lists_acceptance_criteria() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let root = temp.path();
        init_repo(&temp);
        write_file(root, ".tasks/TEST/config.yml", "project_name: TEST\n");
        for (day, criteria) in [(1, "[A works]"), (2, "[A works, B works]")] {
            let task = format!("title: Two\nstatus: Todo\ncreated: 2025-08-01T10:00:00Z\nacceptance_criteria: {criteria}\n");
            write_file(root, ".tasks/TEST/2.yml", &task);
            add_and_commit(root, ".tasks/TEST/2.yml", ("A", "a@example.com"), &format!("2025-08-0{day}T10:00:00Z"), "change");
        }

        let expected = serde_json::json!({"acceptance_criteria": {"old": ["A works"], "new": ["A works", "B works"]}});
        assert_eq!(diff_json(root, "HEAD"), expected);
        let text = String::from_utf8(diff_fields(root, "text", "HEAD").stdout).unwrap();
        assert!(text.contains("acceptance_criteria:\n  - old: [A works]\n  + new: [A works, B works]"), "{text}");
    }
}
