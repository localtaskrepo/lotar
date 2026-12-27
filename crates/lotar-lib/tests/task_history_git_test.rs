use crate::common::git::{git_with, init_repo};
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
    fn task_history_diff_at() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let root = temp.path();
        init_repo(&temp);

        write_file(root, ".tasks/TEST/config.yml", "project_name: TEST\n");
        write_file(root, ".tasks/TEST/1.yml", "title: One\nstatus: TODO\nmodified: 2025-08-01T10:00:00Z\n");
        add_and_commit(root, ".tasks/TEST/1.yml", ("A", "a@example.com"), "2025-08-01T10:00:00Z", "add 1");
        write_file(root, ".tasks/TEST/1.yml", "title: One2\nstatus: IN_PROGRESS\nmodified: 2025-08-02T09:00:00Z\n");
        add_and_commit(root, ".tasks/TEST/1.yml", ("B", "b@example.com"), "2025-08-02T09:00:00Z", "edit 1");

        // History JSON
        let out = crate::common::lotar_cmd().unwrap().current_dir(root).args(["--format", "json", "task", "history", "TEST-1", "-L", "5"]).output().unwrap();
        assert!(out.status.success());
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["status"], "ok");
        let items = v["items"].as_array().unwrap();
        assert!(items.len() >= 2);

        // Diff JSON (latest)
        let out = crate::common::lotar_cmd().unwrap().current_dir(root).args(["--format", "json", "task", "diff", "TEST-1"]).output().unwrap();
        assert!(out.status.success());
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(v["patch"].as_str().unwrap().contains("diff"));

        // At JSON (first commit)
        // Extract last item commit (oldest) from history
        let first_commit = items.last().unwrap()["commit"].as_str().unwrap();
        let out = crate::common::lotar_cmd().unwrap().current_dir(root).args(["--format", "json", "task", "at", "TEST-1", first_commit]).output().unwrap();
        assert!(out.status.success());
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(v["content"].as_str().unwrap().contains("title: One"));
    }

    /// DEV-1687: every way to name a commit finds an archived ticket where
    /// that commit had it, also a commit that didn't touch the ticket.
    #[test]
    fn archived_task_is_found_at_any_commit_name() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let root = temp.path();
        init_repo(&temp);
        let author = ("A", "a@example.com");
        let ticket = |title: &str, status: &str| format!("title: {title}\nstatus: {status}\npriority: Low\nmodified: 2025-08-01T10:00:00Z\n");
        write_file(root, ".tasks/TEST/config.yml", "project_name: TEST\n");
        // git takes TEST-2 for a copy of this one.
        write_file(root, ".tasks/TEST/1.yml", &ticket("One", "Todo"));
        add_and_commit(root, ".tasks", author, "2025-08-01T10:00:00Z", "add 1");
        git_with(root, &["-c", "tag.gpgsign=false", "tag", "before"], &[]);
        write_file(root, ".tasks/TEST/2.yml", &ticket("Two", "Todo"));
        add_and_commit(root, ".tasks", author, "2025-08-02T10:00:00Z", "add 2");
        write_file(root, ".tasks/TEST/2.yml", &ticket("Two", "Done"));
        add_and_commit(root, ".tasks", author, "2025-08-03T10:00:00Z", "finish 2");
        git_with(root, &["-c", "tag.gpgsign=false", "tag", "-a", "finished", "-m", "finished"], &[]);
        git_with(root, &["branch", "finished-branch"], &[]);
        write_file(root, "src/a.txt", "a\n");
        add_and_commit(root, "src", author, "2025-08-04T10:00:00Z", "code only");
        std::fs::create_dir_all(root.join(".tasks/TEST/@archive")).unwrap();
        std::fs::rename(root.join(".tasks/TEST/2.yml"), root.join(".tasks/TEST/@archive/2.yml")).unwrap();
        add_and_commit(root, ".tasks", author, "2025-08-05T10:00:00Z", "archive 2");

        let run = |args: &[&str]| {
            let out = crate::common::lotar_cmd().unwrap().current_dir(root).args(["--format", "json", "task"]).args(args).output().unwrap();
            let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            (out.status.success(), text)
        };
        let field = |args: &[&str], name: &str| {
            let (ok, text) = run(args);
            assert!(ok, "{args:?}: {text}");
            serde_json::from_str::<Value>(&text).unwrap()[name].clone()
        };

        let full = &git_with(root, &["rev-parse", "HEAD~2"], &[]);
        let patch = field(&["diff", "TEST-2", "--commit", full], "patch");
        assert!(patch.as_str().unwrap().contains("+status: Done"), "{patch}");
        for rev in [full.as_str(), &full[..8], "HEAD~2", "finished", "finished-branch"] {
            assert_eq!(field(&["at", "TEST-2", rev], "content"), ticket("Two", "Done"), "{rev}");
            assert_eq!(field(&["diff", "TEST-2", "--commit", rev], "patch"), patch, "{rev}");
        }

        // The code commit between the last change and the archive.
        assert_eq!(field(&["at", "TEST-2", "HEAD~1"], "content"), ticket("Two", "Done"));

        for args in [&["at", "TEST-2", "before"][..], &["diff", "TEST-2", "--commit", "before"]] {
            let (ok, text) = run(args);
            assert!(!ok, "{text}");
            assert!(text.contains("TEST-2 does not exist in commit 'before'"), "{text}");
        }

        let history = field(&["history", "TEST-2"], "items");
        let messages: Vec<&str> = history.as_array().unwrap().iter().map(|item| item["message"].as_str().unwrap()).collect();
        assert_eq!(messages, ["archive 2", "finish 2", "add 2"]);
    }

    /// DEV-2073: git escapes a path with a non-English letter unless told
    /// not to.
    #[test]
    fn a_folder_with_a_non_english_letter_reads_the_same_history() {
        assert_same_history("Bücher", "PM");
    }

    /// DEV-2073: a project prefix can have such a letter too.
    #[test]
    fn a_prefix_with_a_non_english_letter_reads_the_same_history() {
        assert_same_history("Books", "ÉTÉ");
    }

    fn assert_same_history(folder: &str, project: &str) {
        crate::common::require_git();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let english = old_versions("Books", "PM", now);
        for (answer, expected) in english.iter().zip([&["Todo", "Done"][..], &["status: Todo"], &["Todo", "Done"], &["Todo 48", "Done 48"]]) {
            assert!(expected.iter().all(|text| answer.contains(text)), "{expected:?}: {answer}");
        }
        assert_eq!(old_versions(folder, project, now), english);
    }

    /// What the commands that read old versions say of a ticket finished and
    /// then archived, in the workspace `folder` of a repository. The project,
    /// folder and hashes are replaced and hours rounded, so that the results
    /// of two places compare.
    fn old_versions(folder: &str, project: &str, now: u64) -> Vec<String> {
        let temp = crate::common::temp_dir();
        let repo = temp.path();
        init_repo(&temp);
        let root = repo.join(folder);
        let day = 24 * 60 * 60;
        let commit = |days_ago: u64, message: &str| add_and_commit(repo, ".", ("A", "a@example.com"), &format!("@{} +0000", now - days_ago * day), message);
        let ticket = |status: &str| format!("title: One\nstatus: {status}\npriority: Low\ncreated: 2025-08-01T10:00:00Z\n");
        let file = format!(".tasks/{project}/1.yml");
        write_file(&root, &format!(".tasks/{project}/config.yml"), &format!("project_name: {project}\n"));
        write_file(&root, &file, &ticket("Todo"));
        commit(4, "add");
        write_file(&root, &file, &ticket("Done"));
        commit(2, "finish");
        std::fs::create_dir_all(root.join(format!(".tasks/{project}/@archive"))).unwrap();
        std::fs::rename(root.join(&file), root.join(format!(".tasks/{project}/@archive/1.yml"))).unwrap();
        commit(1, "archive");

        let id = format!("{project}-1");
        let run = |args: &[&str]| {
            let out = crate::common::lotar_cmd().unwrap().current_dir(&root).args(["--format", "json"]).args(args).output().unwrap();
            assert!(out.status.success(), "{folder} {project} {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            serde_json::from_slice::<Value>(&out.stdout).unwrap()
        };
        let finish = git_with(repo, &["rev-parse", "HEAD~1"], &[]);
        let add = git_with(repo, &["rev-parse", "HEAD~2"], &[]);
        let durations = run(&["stats", "time-in-status", "--since", "7d"]);
        let mut statuses: Vec<String> = Vec::new();
        for item in durations["items"].as_array().unwrap() {
            for entry in item["items"].as_array().unwrap() {
                statuses.push(format!("{} {:.0}", entry["status"].as_str().unwrap(), entry["hours"].as_f64().unwrap()));
            }
        }
        statuses.sort();
        [
            run(&["task", "diff", &id, "--commit", "HEAD~1", "--fields"]).to_string(),
            run(&["task", "at", &id, "HEAD~2"]).to_string(),
            run(&["task", "history-by-field", "status", &id]).to_string(),
            statuses.join(", "),
        ]
        .map(|text| text.replace(&finish, "<finish>").replace(&add, "<add>").replace(folder, "<folder>").replace(project, "<project>"))
        .to_vec()
    }

    /// DEV-217: a freshly initialised repository has no commits yet; its
    /// tasks simply have no history instead of failing.
    #[test]
    fn task_history_is_empty_before_the_first_commit() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let root = temp.path();
        init_repo(&temp);
        write_file(root, ".tasks/TEST/config.yml", "project_name: TEST\n");
        write_file(root, ".tasks/TEST/1.yml", "title: One\nstatus: TODO\nmodified: 2025-08-01T10:00:00Z\n");

        let out = crate::common::lotar_cmd().unwrap().current_dir(root).args(["--format", "json", "task", "history", "TEST-1"]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["status"], "ok");
        assert_eq!(v["items"].as_array().unwrap().len(), 0);
    }

    /// DEV-1925: git compares paths with case, also where the disk does not,
    /// so an ID typed in lowercase is looked up by its folder's real spelling.
    #[test]
    fn lowercase_id_reads_the_same_history() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let root = temp.path();
        init_repo(&temp);
        let ticket = |status: &str| format!("title: One\nstatus: {status}\npriority: Low\ncreated: 2025-08-01T10:00:00Z\nmodified: 2025-08-01T10:00:00Z\n");
        write_file(root, ".tasks/ALPH/config.yml", "project_name: ALPH\n");
        write_file(root, ".tasks/ALPH/1.yml", &ticket("Todo"));
        add_and_commit(root, ".tasks", ("A", "a@example.com"), "2025-08-01T10:00:00Z", "add 1");
        write_file(root, ".tasks/ALPH/1.yml", &ticket("Done"));
        add_and_commit(root, ".tasks", ("A", "a@example.com"), "2025-08-02T10:00:00Z", "finish 1");
        write_file(root, ".tasks/ALPH/2.yml", &ticket("Todo"));
        // The redirect a moved ticket leaves behind.
        write_file(root, ".tasks/OLD/3.yml", "title: One\ncreated: 2025-08-01T10:00:00Z\ndeleted_at: 2025-08-01T10:00:00Z\nmoved_to: ALPH-1\n");

        let run = |format: &str, args: &[&str]| {
            let out = crate::common::lotar_cmd().unwrap().current_dir(root).args(["--format", format, "task"]).args(args).output().unwrap();
            (out.status.code(), String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
        };
        let commands: [(&[&str], &[&str], &str); 5] = [
            (&["history"], &[], "finish 1"),
            (&["history-field", "status"], &[], "Done"),
            (&["diff"], &[], "+status: Done"),
            (&["diff"], &["--fields"], "Done"),
            (&["at"], &["HEAD~1"], "status: Todo"),
        ];
        for (before, after, expected) in commands {
            let with = |id: &'static str| [before, &[id], after].concat();
            for format in ["text", "json"] {
                let real = run(format, &with("ALPH-1"));
                assert_eq!(real.0, Some(0), "{before:?}: {}", real.2);
                assert!(real.1.contains(expected), "{before:?}: {}", real.1);
                for id in ["alph-1", "Alph-1", "old-3"] {
                    assert_eq!(run(format, &with(id)), real, "{format} {before:?} {id}");
                }
            }
            let json: Value = serde_json::from_str(&run("json", &with("alph-1")).1).unwrap();
            assert_eq!((json["id"].as_str(), json["project"].as_str()), (Some("ALPH-1"), Some("ALPH")), "{before:?}");

            for id in ["alph-9", "beta-1"] {
                let (code, _, err) = run("text", &with(id));
                assert_eq!(code, Some(1), "{before:?} {id}");
                assert!(err.contains("not found"), "{before:?} {id}: {err}");
            }
        }

        // A ticket that was never committed.
        assert!(run("text", &["history", "alph-2"]).1.contains("No history for this task."));
        assert!(run("text", &["diff", "alph-2"]).2.contains("No commits for this task file"));
        assert!(run("text", &["at", "alph-2", "HEAD"]).2.contains("ALPH-2 does not exist in commit 'HEAD'"));
    }

    /// DEV-297: the timeline lists commits whose message names the task's ID,
    /// not only those of its file, and not those naming a longer ID.
    #[test]
    fn timeline_lists_commits_naming_the_task() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let root = temp.path();
        init_repo(&temp);
        write_file(root, ".tasks/TEST/config.yml", "project_name: TEST\n");
        write_file(root, ".tasks/TEST/1.yml", "title: One\nstatus: TODO\nmodified: 2025-08-01T10:00:00Z\n");
        add_and_commit(root, ".tasks/TEST/1.yml", ("A", "a@example.com"), "2025-08-01T10:00:00Z", "TEST-1 add the ticket");
        write_file(root, "src/a.txt", "a\n");
        add_and_commit(root, "src/a.txt", ("A", "a@example.com"), "2025-08-02T10:00:00Z", "TEST-1 Fix login");
        write_file(root, "src/b.txt", "b\n");
        add_and_commit(root, "src/b.txt", ("A", "a@example.com"), "2025-08-03T10:00:00Z", "TEST-12 Other work");

        let out = crate::common::lotar_cmd().unwrap().current_dir(root).args(["--format", "json", "task", "timeline", "TEST-1"]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        let messages: Vec<&str> =
            v["entries"].as_array().unwrap().iter().filter(|entry| entry["kind"] == "commit").map(|entry| entry["message"].as_str().unwrap()).collect();
        assert_eq!(messages, ["TEST-1 add the ticket", "TEST-1 Fix login"]);
    }
}

/// DEV-95: the REST history endpoint and the CLI must resolve the
/// repo-relative task path the same way when the tasks directory is reached
/// through a symlink (for example macOS `/tmp` -> `/private/tmp`).
#[cfg(unix)]
mod symlinked_workspace {
    use super::*;

    mod git_required {
        use super::*;
        use crate::common::env_mutex::{EnvVarGuard, lock_var};
        use lotar::api_server::{ApiServer, HttpRequest};
        use std::collections::HashMap;

        #[test]
        fn rest_and_cli_history_agree_through_symlinked_tasks_dir() {
            crate::common::require_git();
            let temp = crate::common::temp_dir();
            let repo = std::fs::canonicalize(temp.path()).unwrap();
            init_repo(&temp);
            write_file(&repo, ".tasks/TEST/config.yml", "project_name: TEST\n");
            write_file(&repo, ".tasks/TEST/1.yml", "title: One\nstatus: TODO\n");
            add_and_commit(&repo, ".tasks/TEST/1.yml", ("A", "a@example.com"), "2025-08-01T10:00:00Z", "add 1");

            // Reach the same workspace through a symlink, as with /tmp on macOS.
            let link_parent = crate::common::temp_dir();
            let link = link_parent.path().join("workspace-link");
            std::os::unix::fs::symlink(&repo, &link).unwrap();
            let linked_tasks = link.join(".tasks");

            let cli = crate::common::lotar_cmd()
                .unwrap()
                .current_dir(&repo)
                .env("LOTAR_TASKS_DIR", &linked_tasks)
                .args(["--format", "json", "task", "history", "TEST-1"])
                .output()
                .unwrap();
            assert!(cli.status.success(), "CLI history failed: {}", String::from_utf8_lossy(&cli.stderr));
            let cli_json: Value = serde_json::from_slice(&cli.stdout).unwrap();
            let cli_commits: Vec<String> = cli_json["items"].as_array().unwrap().iter().map(|item| item["commit"].as_str().unwrap().to_string()).collect();
            assert_eq!(cli_commits.len(), 1, "CLI output: {cli_json}");

            // The server derives the repo root from its (canonical) working
            // directory while the tasks dir is the symlinked path.
            let _cwd_lock = lock_var("LOTAR_CWD");
            let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &linked_tasks.to_string_lossy());
            let prev_cwd = std::env::current_dir().unwrap();
            std::env::set_current_dir(&repo).unwrap();
            let mut api = ApiServer::new();
            lotar::routes::initialize(&mut api);
            let mut query = HashMap::new();
            query.insert("id".to_string(), "TEST-1".to_string());
            let resp =
                api.handle_request(&HttpRequest { method: "GET".into(), path: "/api/tasks/history".into(), query, headers: HashMap::new(), body: Vec::new() });
            std::env::set_current_dir(prev_cwd).unwrap();

            let body: Value = serde_json::from_slice(&resp.body).unwrap();
            assert_eq!(resp.status, 200, "REST history failed: {body}");
            let rest_commits: Vec<String> = body["data"].as_array().unwrap().iter().map(|item| item["commit"].as_str().unwrap().to_string()).collect();
            assert_eq!(rest_commits, cli_commits);
        }
    }

    /// `limit` cuts the newest commits; without it all of them come (DEV-1819).
    #[test]
    fn rest_history_limit() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let root = temp.path();
        init_repo(&temp);
        write_file(root, ".tasks/TEST/config.yml", "project_name: TEST\n");
        for day in 1..=3 {
            write_file(root, ".tasks/TEST/1.yml", &format!("title: Edit {day}\nstatus: TODO\n"));
            add_and_commit(root, ".tasks/TEST/1.yml", ("A", "a@example.com"), &format!("2025-08-0{day}T10:00:00Z"), &format!("edit {day}"));
        }
        let _tasks = crate::common::env_mutex::EnvVarGuard::set("LOTAR_TASKS_DIR", &root.join(".tasks").to_string_lossy());
        let mut api = lotar::api_server::ApiServer::new();
        lotar::routes::initialize(&mut api);
        for (limit, expected) in
            [(None, vec!["edit 3", "edit 2", "edit 1"]), (Some("2"), vec!["edit 3", "edit 2"]), (Some("9"), vec!["edit 3", "edit 2", "edit 1"])]
        {
            let mut query = std::collections::HashMap::from([("id".to_string(), "TEST-1".to_string())]);
            query.extend(limit.map(|limit: &str| ("limit".to_string(), limit.to_string())));
            let resp = api.handle_request(&lotar::api_server::HttpRequest {
                method: "GET".into(),
                path: "/api/tasks/history".into(),
                query,
                headers: std::collections::HashMap::new(),
                body: Vec::new(),
            });
            let body: Value = serde_json::from_slice(&resp.body).unwrap();
            assert_eq!(resp.status, 200, "limit={limit:?}: {body}");
            let messages: Vec<&str> = body["data"].as_array().unwrap().iter().map(|item| item["message"].as_str().unwrap()).collect();
            assert_eq!(messages, expected, "limit={limit:?}");
        }
    }
}
