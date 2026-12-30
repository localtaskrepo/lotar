//! DEV-2354: `lotar list --matches` shows where the search text matched.

use crate::common::cli::{Run, lotar_in};
use serde_json::{Value, json};
use std::path::Path;

const HINT: &str = "--matches has no text to show";

fn workspace() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join(".tasks/MA");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(tmp.path().join(".tasks/config.yml"), "default:\n  project: MA\n").unwrap();
    let comment = |text: &str, more: &str| format!("- date: 2026-01-02T00:00:00Z\n  text: \"{text}\"\n{more}");
    let deleted = "  deleted_at: 2026-01-03T00:00:00Z\n";
    let many: String = (1..=5).map(|n| comment(&format!("attempt {n} timed out"), "")).collect();
    for (number, fields) in [
        (
            1,
            format!(
                "title: Push gives up\ndescription: \"The proxy\\nrefuses\"\nacceptance_criteria:\n- Works behind a firewall\nreferences:\n- link: https://example.com/runbook\ncomments:\n{}{}",
                comment("removed: did not finish", deleted),
                comment("`git push`\\nstopped: did not finish within 600s", "")
            ),
        ),
        (2, format!("title: Slow network\ncomments:\n{many}")),
        (3, "title: Firewall rules\ntags: [ops]\n".to_string()),
    ] {
        let ticket = format!("{fields}status: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-0{number}T00:00:00Z\n");
        std::fs::write(dir.join(format!("{number}.yml")), ticket).unwrap();
    }
    tmp
}

/// Stdout and stderr of `lotar <args>`.
fn run(dir: &Path, args: &[&str]) -> (String, String) {
    let output = lotar_in(dir).env_remove("LOTAR_TASKS_DIR").succeeds(args);
    (String::from_utf8(output.stdout).unwrap(), String::from_utf8(output.stderr).unwrap())
}

/// The lines that `--matches` adds to the text of `lotar list <args>`, whose
/// other lines stay the same.
fn added(dir: &Path, args: &[&str]) -> Vec<String> {
    let (without, _) = run(dir, &[&["list"], args].concat());
    let (with, _) = run(dir, &[&["list", "--matches"], args].concat());
    let (added, rest): (Vec<&str>, Vec<&str>) = with.lines().partition(|line| line.starts_with("    "));
    assert_eq!(rest, without.lines().collect::<Vec<_>>(), "{args:?}");
    added.iter().map(|line| line.trim().to_string()).collect()
}

#[test]
fn each_kind_of_term_shows_where_it_matched() {
    let tmp = workspace();
    let comment = "comment #2: `git push` stopped: did not finish within 600s";
    for (query, expected) in [
        ("600s", &[comment][..]),
        ("\"stopped: did not\"", &[comment]),
        ("/within \\d+s/", &[comment]),
        ("comment:finish", &[comment]),
        // A typo of `finish`.
        ("finihs", &[comment]),
        ("desc:refuses", &["description: The proxy refuses"]),
        ("runbook", &["reference: https://example.com/runbook"]),
        ("behind", &["acceptance criteria: Works behind a firewall"]),
        ("proxy 600s -oauth", &["description: The proxy refuses", comment]),
        // Also in the title of another ticket, which the list prints.
        ("firewall", &["acceptance criteria: Works behind a firewall"]),
        ("timed", &["comment #1: attempt 1 timed out", "comment #2: attempt 2 timed out", "comment #3: attempt 3 timed out", "… 2 more excerpt(s) not shown"]),
    ] {
        assert_eq!(added(tmp.path(), &[query]), expected, "{query}");
        assert_eq!(added(tmp.path(), &[query, "--all-repos"]), expected, "{query} in all repos");
        assert!(!run(tmp.path(), &["list", "--matches", query]).1.contains(HINT), "{query}");
    }
}

#[test]
fn a_page_keeps_its_tickets_and_order() {
    let tmp = workspace();
    for page in ["1", "2", "3"] {
        added(tmp.path(), &["/firewall|timed/", "--limit", "1", "--page", page, "--sort-by", "title"]);
    }
}

#[test]
fn a_query_without_search_text_lists_as_usual_with_one_hint() {
    let tmp = workspace();
    for args in [&["status:todo"][..], &["--tag", "ops"], &["status:todo -oauth"], &["title:push"], &["status:todo", "--all-repos"], &["status:done"]] {
        assert_eq!(added(tmp.path(), args), [""; 0], "{args:?}");
        let (_, stderr) = run(tmp.path(), &[&["list", "--matches"], args].concat());
        assert_eq!(stderr.matches(HINT).count(), 1, "{args:?}: {stderr}");
    }
}

#[test]
fn json_adds_the_matches_to_each_ticket() {
    let tmp = workspace();
    let list = |args: &[&str]| -> Value { serde_json::from_str(&run(tmp.path(), &[&["--format", "json", "list"], args].concat()).0).unwrap() };
    for more in [&[][..], &["--all-repos"]] {
        let without = list(&[&["/firewall|timed/"], more].concat());
        let mut with = list(&[&["/firewall|timed/", "--matches"], more].concat());
        let mut found = Vec::new();
        for task in with["tasks"].as_array_mut().unwrap() {
            let task = task.as_object_mut().unwrap();
            found.push((task["id"].clone(), task.remove("matches").unwrap(), task.remove("matches_omitted")));
        }
        assert_eq!(with, without, "nothing else changes");
        let attempt = |n: usize| json!({"field": "comment", "comment": n, "excerpt": format!("attempt {n} timed out")});
        let expected = [
            (json!("MA-3"), json!([]), None),
            (json!("MA-2"), json!([attempt(1), attempt(2), attempt(3)]), Some(json!(2))),
            (json!("MA-1"), json!([{"field": "acceptance_criteria", "excerpt": "Works behind a firewall"}]), None),
        ];
        assert_eq!(found, expected);
    }
    // The hint is on stderr, so stdout stays one document.
    let (stdout, stderr) = run(tmp.path(), &["--format", "json", "list", "status:todo", "--matches"]);
    assert_eq!(serde_json::from_str::<Value>(&stdout).unwrap()["total"], json!(3));
    assert!(stderr.contains(HINT), "{stderr}");
}
