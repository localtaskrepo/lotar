//! DEV-2299: the history of a ticket changed on two branches that were merged.
//! Each commit counts for what it changed itself, not against the commit of
//! the other branch that comes before it by date.

use crate::common::git::{git, git_with, init_repo};
use serde_json::{Value, json};
use std::path::Path;

const TICKET: &str = ".tasks/TEST/1.yml";

fn ticket(status: &str, priority: &str) -> String {
    format!("title: One\nstatus: {status}\npriority: {priority}\neffort: 4h\ncreated: 2025-12-01T00:00:00Z\nmodified: 2025-12-01T00:00:00Z\n")
}

fn write(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// Commit everything at midnight UTC of `day` December 2025; returns the hash.
fn commit(root: &Path, day: u32, message: &str) -> String {
    let date = format!("2025-12-{day:02}T00:00:00Z");
    git(root, &["add", "-A"]);
    git_with(root, &["commit", "-q", "-m", message], &[("GIT_AUTHOR_DATE", &date), ("GIT_COMMITTER_DATE", &date)]);
    git(root, &["rev-parse", "HEAD"])
}

/// Write `content` to the ticket and commit it.
fn edit(root: &Path, day: u32, content: &str) -> String {
    write(root, TICKET, content);
    commit(root, day, &format!("edit on day {day}"))
}

/// Merge `branch` with the files as `resolve` leaves them, whatever the sides say.
fn merge(root: &Path, day: u32, branch: &str, resolve: impl FnOnce()) -> String {
    git(root, &["merge", "-q", "--no-ff", "--no-commit", "-s", "ours", branch]);
    resolve();
    commit(root, day, &format!("merge {branch}"))
}

/// A repository on `main` with the ticket added as `Todo` on 1 December, and
/// the branch `br` started there; returns the hash of that commit too.
fn workspace() -> (tempfile::TempDir, String) {
    crate::common::require_git();
    let temp = crate::common::temp_dir();
    let root = temp.path();
    init_repo(root);
    write(root, ".tasks/config.yml", "default_project: TEST\n");
    write(root, ".tasks/TEST/config.yml", "project_name: TEST\n");
    let added = edit(root, 1, &ticket("Todo", "Low"));
    git(root, &["branch", "-M", "main"]);
    git(root, &["branch", "br"]);
    (temp, added)
}

fn lotar(root: &Path, args: &[&str]) -> Value {
    let out = crate::common::lotar_cmd().unwrap().current_dir(root).args(["--format", "json"]).args(args).output().unwrap();
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

/// The changes `history-by-field` lists, newest first, as `(old, new, commit)`.
fn field_history(root: &Path, field: &str) -> Vec<(Value, Value, String)> {
    let found = lotar(root, &["task", "history-by-field", field, "TEST-1"]);
    let items = found["items"].as_array().unwrap();
    items.iter().map(|item| (item["old"].clone(), item["new"].clone(), item["commit"].as_str().unwrap().to_string())).collect()
}

fn change(old: &str, new: &str, commit: &str) -> (Value, Value, String) {
    (json!(old), json!(new), commit.to_string())
}

/// The commits `task history` lists, newest first.
fn commits(root: &Path, id: &str) -> Vec<String> {
    let found = lotar(root, &["task", "history", id]);
    found["items"].as_array().unwrap().iter().map(|item| item["commit"].as_str().unwrap().to_string()).collect()
}

fn field_diff(root: &Path, id: &str, commit: &str) -> Value {
    lotar(root, &["task", "diff", id, "--fields", "--commit", commit])["diff"].clone()
}

/// Days per status from 1 to 28 December; both commands must agree.
fn days_in_status(root: &Path) -> Value {
    let window = ["--since", "2025-12-01T00:00:00Z", "--until", "2025-12-28T00:00:00Z"];
    let days = |args: &[&str]| {
        let found = lotar(root, &[args, &window].concat());
        let items = found["items"][0]["items"].as_array().unwrap().clone();
        items.iter().map(|item| (item["status"].as_str().unwrap().to_string(), json!(item["seconds"].as_i64().unwrap() / 86_400))).collect::<Value>()
    };
    let one = days(&["stats", "status", "TEST-1", "--time-in-status"]);
    assert_eq!(days(&["stats", "time-in-status"]), one);
    one
}

/// Whether `effort --transitions` counts the ticket from day `since` to `until`.
fn moved_to(root: &Path, status: &str, since: u32, until: u32) -> bool {
    let (since, until) = (format!("2025-12-{since:02}T00:00:00Z"), format!("2025-12-{until:02}T00:00:00Z"));
    let found = lotar(root, &["stats", "effort", "--transitions", status, "--since", &since, "--until", &until]);
    !found["items"].as_array().unwrap().is_empty()
}

mod git_required {
    use super::*;

    /// The ticket's example: `Done` on `main`, a new priority on `br`.
    #[test]
    fn a_change_on_the_other_branch_is_no_change_back() {
        let (temp, _) = workspace();
        let root = temp.path();
        let done = edit(root, 5, &ticket("Done", "Low"));
        git(root, &["checkout", "-q", "br"]);
        let high = edit(root, 10, &ticket("Todo", "High"));
        git(root, &["checkout", "-q", "main"]);
        let merged = merge(root, 12, "br", || write(root, TICKET, &ticket("Done", "High")));

        assert_eq!(field_history(root, "status"), [change("Todo", "Done", &done)]);
        assert_eq!(field_history(root, "priority"), [change("Low", "High", &high)]);
        assert_eq!(days_in_status(root), json!({"Todo": 4, "Done": 23}));
        assert!(!moved_to(root, "Todo", 8, 28));
        assert!(moved_to(root, "Done", 4, 6));
        assert!(!moved_to(root, "Done", 6, 28));

        // The commit list and `task diff` still leave out the merge.
        let history = lotar(root, &["task", "history", "TEST-1"]).to_string();
        assert!(history.contains(&done) && history.contains(&high) && !history.contains(&merged), "{history}");
        let diff = lotar(root, &["task", "diff", "TEST-1", "--fields"]);
        assert_eq!(diff["diff"], json!({"priority": {"old": "Low", "new": "High"}}));
    }

    #[test]
    fn tags_and_assignee_compare_with_the_own_parent_too() {
        let (temp, _) = workspace();
        let root = temp.path();
        let main = edit(root, 5, &(ticket("Todo", "Low") + "assignee: ann\n"));
        git(root, &["checkout", "-q", "br"]);
        let br = edit(root, 10, &(ticket("Todo", "Low") + "tags: [ui]\n"));
        git(root, &["checkout", "-q", "main"]);
        merge(root, 12, "br", || write(root, TICKET, &(ticket("Todo", "Low") + "assignee: ann\ntags: [ui]\n")));

        assert_eq!(field_history(root, "assignee"), [(Value::Null, json!("ann"), main)]);
        assert_eq!(field_history(root, "tags"), [(json!([]), json!(["ui"]), br)]);
    }

    #[test]
    fn a_value_chosen_in_the_merge_counts_from_the_merge() {
        let (temp, _) = workspace();
        let root = temp.path();
        let on_main = edit(root, 5, &ticket("Done", "Low"));
        git(root, &["checkout", "-q", "br"]);
        let on_br = edit(root, 10, &ticket("Done", "High"));
        git(root, &["checkout", "-q", "main"]);
        let merged = merge(root, 12, "br", || write(root, TICKET, &ticket("InProgress", "High")));

        assert_eq!(field_history(root, "status"), [change("Done", "InProgress", &merged), change("Todo", "Done", &on_br), change("Todo", "Done", &on_main)]);
        assert_eq!(days_in_status(root), json!({"Todo": 4, "Done": 7, "InProgress": 16}));
        assert!(moved_to(root, "InProgress", 11, 13));
        assert!(!moved_to(root, "InProgress", 1, 11));
    }

    /// Both branches chose a status: the merge settles which one counts on.
    #[test]
    fn the_merged_status_counts_from_the_merge() {
        let (temp, _) = workspace();
        let root = temp.path();
        let done = edit(root, 5, &ticket("Done", "Low"));
        git(root, &["checkout", "-q", "br"]);
        let started = edit(root, 10, &ticket("InProgress", "High"));
        git(root, &["checkout", "-q", "main"]);
        merge(root, 12, "br", || write(root, TICKET, &ticket("Done", "High")));

        assert_eq!(field_history(root, "status"), [change("Todo", "InProgress", &started), change("Todo", "Done", &done)]);
        assert_eq!(days_in_status(root), json!({"Todo": 4, "Done": 21, "InProgress": 2}));
        assert!(!moved_to(root, "Done", 11, 13), "the merge took over main's value");
    }

    /// A merge inside a branch says nothing about a change it hasn't seen.
    #[test]
    fn a_merge_of_older_branches_does_not_undo_a_later_change() {
        let (temp, _) = workspace();
        let root = temp.path();
        git(root, &["branch", "other"]);
        let done = edit(root, 5, &ticket("Done", "Low"));
        git(root, &["checkout", "-q", "other"]);
        edit(root, 6, &(ticket("Todo", "Low") + "tags: [ui]\n"));
        git(root, &["checkout", "-q", "br"]);
        edit(root, 7, &ticket("Todo", "High"));
        merge(root, 8, "other", || write(root, TICKET, &(ticket("Todo", "High") + "tags: [ui]\n")));
        git(root, &["checkout", "-q", "main"]);
        merge(root, 12, "br", || write(root, TICKET, &(ticket("Done", "High") + "tags: [ui]\n")));

        assert_eq!(field_history(root, "status"), [change("Todo", "Done", &done)]);
        assert_eq!(days_in_status(root), json!({"Todo": 4, "Done": 23}));
    }

    #[test]
    fn a_change_on_one_branch_counts_from_its_own_commit() {
        let (temp, _) = workspace();
        let root = temp.path();
        write(root, "readme.txt", "main went on\n");
        commit(root, 3, "other work");
        git(root, &["checkout", "-q", "br"]);
        let done = edit(root, 10, &ticket("Done", "Low"));
        git(root, &["checkout", "-q", "main"]);
        merge(root, 12, "br", || write(root, TICKET, &ticket("Done", "Low")));

        assert_eq!(field_history(root, "status"), [change("Todo", "Done", &done)]);
        assert_eq!(days_in_status(root), json!({"Todo": 9, "Done": 18}));
        assert!(moved_to(root, "Done", 9, 11));
        assert!(!moved_to(root, "Done", 11, 28));
    }

    /// `main` never touched the ticket: going back to its value is the merge's change.
    #[test]
    fn a_merge_that_undoes_the_only_change_is_listed() {
        let (temp, _) = workspace();
        let root = temp.path();
        write(root, "readme.txt", "main went on\n");
        commit(root, 3, "other work");
        git(root, &["checkout", "-q", "br"]);
        let done = edit(root, 10, &ticket("Done", "High"));
        git(root, &["checkout", "-q", "main"]);
        let merged = merge(root, 12, "br", || write(root, TICKET, &ticket("Todo", "High")));

        assert_eq!(field_history(root, "status"), [change("Done", "Todo", &merged), change("Todo", "Done", &done)]);
        assert_eq!(days_in_status(root), json!({"Todo": 25, "Done": 2}));
        assert!(moved_to(root, "Todo", 11, 13));
    }

    /// Another ticket whose number ends the same, changed on the other branch.
    #[test]
    fn a_merge_of_another_ticket_changes_nothing() {
        let (temp, _) = workspace();
        let root = temp.path();
        let done = edit(root, 5, &ticket("Done", "Low"));
        git(root, &["checkout", "-q", "br"]);
        write(root, ".tasks/TEST/11.yml", &ticket("Todo", "Low"));
        commit(root, 10, "add 11");
        git(root, &["checkout", "-q", "main"]);
        merge(root, 12, "br", || write(root, ".tasks/TEST/11.yml", &ticket("Todo", "Low")));

        assert_eq!(field_history(root, "status"), [change("Todo", "Done", &done)]);
        let one = lotar(root, &["stats", "status", "TEST-1", "--time-in-status", "--since", "2025-12-01T00:00:00Z", "--until", "2025-12-28T00:00:00Z"]);
        assert_eq!(one["items"][0]["total_seconds"], 27 * 86_400);
        assert_eq!(one["items"][0]["items"][0], json!({"status": "Done", "seconds": 23 * 86_400, "hours": 552.0, "percent": 23.0 / 27.0}));
    }

    /// DEV-2309: git's log for `1.yml` also finds the merge of `11.yml`. A
    /// ticket without commits must not read the whole repository's for it.
    #[test]
    fn a_ticket_without_commits_has_no_history_after_a_merge_of_another() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let root = temp.path();
        init_repo(root);
        write(root, ".tasks/config.yml", "default_project: TEST\n");
        write(root, ".tasks/TEST/config.yml", "project_name: TEST\n");
        commit(root, 1, "start");
        git(root, &["branch", "-M", "main"]);
        git(root, &["checkout", "-q", "-b", "br"]);
        write(root, ".tasks/TEST/11.yml", &ticket("Todo", "Low"));
        commit(root, 5, "add 11");
        git(root, &["checkout", "-q", "main"]);
        merge(root, 12, "br", || write(root, ".tasks/TEST/11.yml", &ticket("Todo", "High")));
        write(root, TICKET, &ticket("Done", "Low"));

        let trace = temp.path().join("git-trace.json");
        let window = ["--since", "2025-12-01T00:00:00Z", "--until", "2025-12-28T00:00:00Z"];
        let items = |args: &[&str]| {
            let _ = std::fs::remove_file(&trace);
            let out =
                crate::common::lotar_cmd().unwrap().current_dir(root).env("GIT_TRACE2_EVENT", &trace).args(["--format", "json"]).args(args).output().unwrap();
            assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
            let calls: Vec<Vec<String>> = std::fs::read_to_string(&trace)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .filter(|event| event["event"] == "start")
                .map(|event| serde_json::from_value(event["argv"].clone()).unwrap())
                .collect();
            assert!(calls.iter().any(|argv| argv.iter().any(|arg| arg == "log")), "{args:?}: {calls:?}");
            // `--` without a path after it: git lists every commit.
            let whole: Vec<_> = calls.iter().filter(|argv| argv.last().is_some_and(|arg| arg == "--")).collect();
            assert!(whole.is_empty(), "{args:?} reads every commit: {whole:?}");
            serde_json::from_slice::<Value>(&out.stdout).unwrap()["items"].as_array().unwrap().clone()
        };

        assert_eq!(items(&["task", "history-by-field", "status", "TEST-1"]), [] as [Value; 0]);
        assert_eq!(items(&[&["stats", "status", "TEST-1", "--time-in-status"], &window[..]].concat()), [] as [Value; 0]);
        let all = items(&[&["stats", "time-in-status"], &window[..]].concat());
        assert!(!all.iter().any(|item| item["id"] == "TEST-1"), "{all:?}");
        assert_eq!(items(&[&["stats", "effort", "--transitions", "Done"], &window[..]].concat()), [] as [Value; 0]);
    }

    #[test]
    fn an_archived_ticket_keeps_its_changes() {
        let (temp, _) = workspace();
        let root = temp.path();
        let done = edit(root, 5, &ticket("Done", "Low"));
        lotar(root, &["task", "archive", "TEST-1"]);
        commit(root, 7, "archive");
        assert_eq!(field_history(root, "status"), [change("Todo", "Done", &done)]);
        assert_eq!(days_in_status(root), json!({"Todo": 4, "Done": 23}));

        // Changed on the other branch before it was archived there.
        git(root, &["checkout", "-q", "br"]);
        let high = edit(root, 10, &ticket("Todo", "High"));
        git(root, &["checkout", "-q", "main"]);
        let archived = root.join(".tasks/TEST/@archive/1.yml");
        assert!(archived.exists(), "archive folder");
        let text = std::fs::read_to_string(&archived).unwrap().replace("Low", "High");
        merge(root, 12, "br", || std::fs::write(&archived, text).unwrap());
        assert_eq!(field_history(root, "status"), [change("Todo", "Done", &done)]);
        assert_eq!(field_history(root, "priority"), [change("Low", "High", &high)]);
        assert_eq!(days_in_status(root), json!({"Todo": 4, "Done": 23}));
    }

    #[test]
    fn a_moved_ticket_keeps_its_changes() {
        let (temp, _) = workspace();
        let root = temp.path();
        let done = edit(root, 5, &ticket("Done", "Low"));
        write(root, ".tasks/WEB/config.yml", "project_name: WEB\n");
        lotar(root, &["task", "move", "TEST-1", "--to", "WEB"]);
        commit(root, 7, "move");
        assert_eq!(field_history(root, "status"), [change("Todo", "Done", &done)]);

        // Changed on the other branch under its old ID.
        git(root, &["checkout", "-q", "br"]);
        let high = edit(root, 10, &ticket("Todo", "High"));
        git(root, &["checkout", "-q", "main"]);
        let moved = root.join(".tasks/WEB/1.yml");
        let text = std::fs::read_to_string(&moved).unwrap().replace("Low", "High");
        merge(root, 12, "br", || std::fs::write(&moved, text).unwrap());
        assert_eq!(field_history(root, "status"), [change("Todo", "Done", &done)]);
        assert_eq!(field_history(root, "priority"), [change("Low", "High", &high)]);
        let window = ["--since", "2025-12-01T00:00:00Z", "--until", "2025-12-28T00:00:00Z"];
        let found = lotar(root, &[&["stats", "status", "WEB-1", "--time-in-status"], &window[..]].concat());
        assert_eq!(found["items"][0]["items"][0]["status"], "Done");
        assert_eq!(found["items"][0]["items"][0]["seconds"], 23 * 86_400);
        assert!(!moved_to(root, "Todo", 8, 28));
    }

    /// Conflict markers committed with the merge: the versions around them count.
    #[test]
    fn a_version_that_cannot_be_read_is_passed_over() {
        let (temp, _) = workspace();
        let root = temp.path();
        let done = edit(root, 5, &ticket("Done", "Low"));
        git(root, &["checkout", "-q", "br"]);
        edit(root, 10, &ticket("Todo", "High"));
        git(root, &["checkout", "-q", "main"]);
        let broken = "title: One\n<<<<<<< HEAD\nstatus: Done\n=======\nstatus: Todo\n>>>>>>> br\n";
        merge(root, 12, "br", || write(root, TICKET, broken));
        assert_eq!(field_history(root, "status"), [change("Todo", "Done", &done)]);
        assert_eq!(days_in_status(root), json!({"Todo": 4, "Done": 23}));

        edit(root, 14, &ticket("Done", "High"));
        assert_eq!(field_history(root, "status"), [change("Todo", "Done", &done)]);
        let reopened = edit(root, 20, &ticket("Todo", "High"));
        assert_eq!(field_history(root, "status"), [change("Done", "Todo", &reopened), change("Todo", "Done", &done)]);
        assert_eq!(days_in_status(root), json!({"Todo": 12, "Done": 15}));
        assert!(moved_to(root, "Todo", 19, 21));
    }

    /// DEV-2308: archived on `main`, then edited on `br` where it wasn't.
    #[test]
    fn an_edit_on_a_branch_that_had_the_ticket_outside_the_archive_is_listed() {
        let (temp, added) = workspace();
        let root = temp.path();
        lotar(root, &["task", "archive", "TEST-1"]);
        let archive = commit(root, 7, "archive");
        git(root, &["checkout", "-q", "br"]);
        let high = edit(root, 10, &ticket("Todo", "High"));
        git(root, &["checkout", "-q", "main"]);
        let archived = root.join(".tasks/TEST/@archive/1.yml");
        let text = std::fs::read_to_string(&archived).unwrap().replace("Low", "High");
        let merged = merge(root, 12, "br", || std::fs::write(&archived, text).unwrap());

        assert_eq!(commits(root, "TEST-1"), [high.clone(), archive, added]);
        assert_eq!(field_diff(root, "TEST-1", "br"), json!({"priority": {"old": "Low", "new": "High"}}));
        let patch = lotar(root, &["task", "diff", "TEST-1", "--commit", "br"])["patch"].to_string();
        assert!(patch.contains("+priority: High"), "{patch}");
        assert_eq!(field_history(root, "priority"), [change("Low", "High", &high)]);

        let out = crate::common::lotar_cmd().unwrap().current_dir(root).args(["task", "diff", "TEST-1", "--fields", "--commit", &merged]).output().unwrap();
        assert!(!out.status.success(), "merge commits stay out");
    }

    /// DEV-2308: the path outside the archive went to another ticket.
    #[test]
    fn another_ticket_at_the_path_before_the_archive_is_not_listed() {
        let other = |priority: &str| ticket("Todo", priority).replace("created: 2025-12-01", "created: 2025-12-08");
        let (temp, added) = workspace();
        let root = temp.path();
        lotar(root, &["task", "archive", "TEST-1"]);
        let archive = commit(root, 7, "archive");
        // `br` has only the other ticket, `both` has this one archived too.
        git(root, &["branch", "both"]);
        git(root, &["checkout", "-q", "br"]);
        edit(root, 8, &other("Low"));
        edit(root, 9, &other("High"));
        git(root, &["checkout", "-q", "both"]);
        edit(root, 10, &other("Low"));
        edit(root, 11, &other("High"));
        git(root, &["checkout", "-q", "main"]);
        let archived = root.join(".tasks/TEST/@archive/1.yml");
        let text = std::fs::read_to_string(&archived).unwrap();
        merge(root, 12, "br", || std::fs::write(&archived, text.replace("Low", "High")).unwrap());
        merge(root, 13, "both", || std::fs::write(&archived, text.replace("Low", "Medium")).unwrap());

        assert_eq!(commits(root, "TEST-1"), [archive, added]);
    }

    /// DEV-2308: the same for a move to another project and a renamed project.
    #[test]
    fn an_edit_on_a_branch_that_had_the_ticket_in_its_earlier_project_is_listed() {
        for renamed in [false, true] {
            let (temp, added) = workspace();
            let root = temp.path();
            if renamed {
                git(root, &["mv", ".tasks/TEST", ".tasks/WEB"]);
                write(root, ".tasks/config.yml", "default_project: WEB\n");
            } else {
                write(root, ".tasks/WEB/config.yml", "project_name: WEB\n");
                lotar(root, &["task", "move", "TEST-1", "--to", "WEB"]);
            }
            let moved = commit(root, 7, "move");
            git(root, &["checkout", "-q", "br"]);
            let high = edit(root, 10, &ticket("Todo", "High"));
            git(root, &["checkout", "-q", "main"]);
            let file = root.join(".tasks/WEB/1.yml");
            let text = std::fs::read_to_string(&file).unwrap().replace("Low", "High");
            merge(root, 12, "br", || std::fs::write(&file, text).unwrap());

            assert_eq!(commits(root, "WEB-1"), [high.clone(), moved, added], "renamed: {renamed}");
            assert_eq!(field_diff(root, "WEB-1", &high), json!({"priority": {"old": "Low", "new": "High"}}));
        }
    }
}
