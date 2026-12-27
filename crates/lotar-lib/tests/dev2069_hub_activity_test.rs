//! DEV-2069: on a hub, activity asked without a project covers every served repo.

use super::cli_serve_features_test::{HUB_ARGS, ServeChild, hub_json, hub_workspace, spawn_serve};
use crate::common::git::{git, git_with, init_repo};
use serde_json::Value;
use std::path::Path;

const DAYS: &str = "since=2026-11-01T00:00:00Z&until=2026-11-30T00:00:00Z";

fn write_task(repo: &Path, project: &str, number: u32) {
    let dir = repo.join(".tasks").join(project);
    std::fs::create_dir_all(&dir).unwrap();
    let at = "2026-11-02T10:00:00Z";
    let text = format!(
        "title: {project} {number}\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: {at}\nmodified: {at}\nhistory:\n- at: {at}\n  actor: tester\n  changes:\n  - field: created\n"
    );
    std::fs::write(dir.join(format!("{number}.yml")), text).unwrap();
}

fn commit(repo: &Path, author: &str, day: u32) {
    let at = format!("2026-11-{day:02}T12:00:00Z");
    git(repo, &["add", "."]);
    git_with(repo, &["commit", "-q", "-m", "tickets"], &[("GIT_AUTHOR_NAME", author), ("GIT_AUTHOR_DATE", &at), ("GIT_COMMITTER_DATE", &at)]);
}

fn get(serve: &ServeChild, route: &str) -> Value {
    hub_json(serve, "GET", &format!("{route}&{DAYS}"), None, 200)["data"].take()
}

fn feed(serve: &ServeChild, query: &str) -> Vec<String> {
    let items = get(serve, &format!("/api/activity/feed?{query}"));
    items.as_array().unwrap().iter().map(|item| item["task_id"].as_str().unwrap().to_string()).collect()
}

fn series(serve: &ServeChild, query: &str) -> Vec<(String, u64)> {
    let items = get(serve, &format!("/api/activity/series?{query}"));
    let mut rows: Vec<_> = items.as_array().unwrap().iter().map(|row| (row["key"].as_str().unwrap().to_string(), row["count"].as_u64().unwrap())).collect();
    rows.sort();
    rows
}

fn rows(expected: &[(&str, u64)]) -> Vec<(String, u64)> {
    expected.iter().map(|(key, count)| (key.to_string(), *count)).collect()
}

mod git_required {
    use super::*;

    #[test]
    fn activity_without_a_project_covers_every_served_repo() {
        crate::common::require_git();
        let (_temp, primary, second) = hub_workspace();
        for repo in [&primary, &second] {
            init_repo(repo);
        }
        for (repo, project, number, author, day) in [
            (&primary, "FIRST", 11, "Ann", 3),
            (&second, "SECOND", 12, "Ann", 4),
            (&primary, "FIRST", 13, "Bob", 5),
            (&second, "SECOND", 14, "Cas", 5),
            (&second, "SECOND", 15, "Ann", 6),
        ] {
            write_task(repo, project, number);
            commit(repo, author, day);
        }
        let mut serve = spawn_serve(&primary, HUB_ARGS);

        assert_eq!(feed(&serve, "limit=50"), ["SECOND-15", "FIRST-13", "SECOND-14", "SECOND-12", "FIRST-11"]);
        assert_eq!(feed(&serve, "limit=2"), ["SECOND-15", "FIRST-13"]);
        assert_eq!(series(&serve, "group=author"), rows(&[("Ann", 3), ("Bob", 1), ("Cas", 1)]));
        assert_eq!(series(&serve, "group=project"), rows(&[("FIRST", 2), ("SECOND", 3)]));
        let days = series(&serve, "group=day");
        assert_eq!(days.iter().map(|(_, count)| *count).collect::<Vec<_>>(), [1, 1, 2, 1], "{days:?}");
        let ann = get(&serve, "/api/activity/series?group=author")[0].take();
        assert_eq!((ann["key"].as_str(), ann["last_date"].as_str()), (Some("Ann"), Some("2026-11-06T12:00:00Z")));

        // An empty or blank project is none (DEV-2075).
        for blank in ["project=", "project=%20"] {
            assert_eq!(feed(&serve, blank), ["SECOND-15", "FIRST-13", "SECOND-14", "SECOND-12", "FIRST-11"], "{blank}");
            assert_eq!(series(&serve, &format!("group=author&{blank}")), rows(&[("Ann", 3), ("Bob", 1), ("Cas", 1)]), "{blank}");
        }

        // A project still reads its own folder only.
        assert_eq!(feed(&serve, "project=FIRST"), ["FIRST-13", "FIRST-11"]);
        assert_eq!(series(&serve, "group=author&project=SECOND"), rows(&[("Ann", 2), ("Cas", 1)]));
        for route in ["feed", "series"] {
            let error = hub_json(&serve, "GET", &format!("/api/activity/{route}?project=NOPE"), None, 400);
            assert_eq!(error["error"]["message"], "Unknown project: 'NOPE'", "{route}");
        }
        serve.stop();

        // One served folder reads a blank project as none too.
        let mut serve = spawn_serve(&second, HUB_ARGS);
        for query in ["project=", "project=%20"] {
            assert_eq!(feed(&serve, query), ["SECOND-15", "SECOND-14", "SECOND-12"], "{query}");
            assert_eq!(series(&serve, &format!("group=author&{query}")), rows(&[("Ann", 2), ("Cas", 1)]), "{query}");
        }
        serve.stop();
    }

    /// Both served folders are in one repository, and a commit changes both.
    #[test]
    fn served_folders_of_one_repository_list_a_change_once() {
        crate::common::require_git();
        let (temp, primary, second) = hub_workspace();
        init_repo(temp.path());
        write_task(&primary, "FIRST", 11);
        write_task(&second, "SECOND", 12);
        commit(temp.path(), "Ann", 3);
        write_task(&second, "SECOND", 13);
        commit(temp.path(), "Ann", 4);
        let mut serve = spawn_serve(&primary, HUB_ARGS);
        assert_eq!(feed(&serve, "limit=50"), ["SECOND-13", "FIRST-11", "SECOND-12"]);
        assert_eq!(series(&serve, "group=author"), rows(&[("Ann", 2)]));
        assert_eq!(series(&serve, "group=project"), rows(&[("FIRST", 1), ("SECOND", 2)]));
        serve.stop();
    }

    /// A served folder outside git has no history; the others still answer.
    #[test]
    fn a_served_folder_outside_git_is_left_out() {
        crate::common::require_git();
        let (_temp, primary, second) = hub_workspace();
        let mut serve = spawn_serve(&primary, HUB_ARGS);
        for route in ["feed", "series"] {
            let error = hub_json(&serve, "GET", &format!("/api/activity/{route}"), None, 400);
            assert_eq!(error["error"]["message"], "Not inside a git repository", "{route}");
        }
        init_repo(&second);
        write_task(&second, "SECOND", 12);
        commit(&second, "Ann", 3);
        assert_eq!(feed(&serve, "limit=50"), ["SECOND-12"]);
        assert_eq!(series(&serve, "group=author"), rows(&[("Ann", 1)]));
        serve.stop();
    }
}
