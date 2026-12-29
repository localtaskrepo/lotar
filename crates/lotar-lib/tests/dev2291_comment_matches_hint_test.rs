//! DEV-2291: a search that doesn't fit on a page and matches mostly in
//! comments says so, and how to narrow it, in `lotar list` and MCP `task_list`.

use crate::common::cli::{Run, lotar_in};
use crate::common::env_mutex::EnvVarGuard;
use crate::common::mcp::tool_result;
use serde_json::{Value, json};
use std::path::Path;

const CLI: &str = "3 of 4 match only in a comment. Leave those out with title: or desc:, or put the best matches first with --sort-by relevance.";
const MCP: &str = "3 of 4 match only in a comment. Leave those out with title: or desc:, or put the best matches first with sort_by=relevance.";

/// `rebase` is in one title and in three tickets only in a comment; `merge` in
/// two descriptions and two comments. One comment has both. `Rebate` is no
/// typo of `rebase` while a ticket contains that word (DEV-2290).
fn workspace() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join(".tasks/CM");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(tmp.path().join(".tasks/config.yml"), "default:\n  project: CM\n").unwrap();
    for (number, fields) in [
        (1, "title: Rebase first\ndescription: Before the merge\n"),
        (2, "title: Alpha\ndescription: After the merge\ncomments:\n- date: 2026-01-02T00:00:00Z\n  text: rebase done\n"),
        (3, "title: Rebate\ncomments:\n- date: 2026-01-02T00:00:00Z\n  text: rebase and merge done\n"),
        (4, "title: Gamma\ncomments:\n- date: 2026-01-02T00:00:00Z\n  text: rebase done\n- date: 2026-01-03T00:00:00Z\n  text: merge done\n"),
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

#[test]
fn list_says_how_many_match_only_in_a_comment() {
    let tmp = workspace();
    for more in [&[][..], &["--page", "2"], &["--all-repos"], &["--sort-by", "title"]] {
        let (stdout, stderr) = run(tmp.path(), &[&["list", "rebase", "--limit", "2"], more].concat());
        assert!(stderr.contains(CLI), "{more:?}: {stderr}");
        assert!(!stdout.contains("only in a comment"), "{more:?}: {stdout}");
    }
    // One word in the description doesn't make up for one that is only in a comment.
    let (_, stderr) = run(tmp.path(), &["list", "rebase merge", "--limit", "2"]);
    assert!(stderr.contains(CLI), "{stderr}");
}

#[test]
fn json_keeps_the_list_and_warns_on_stderr() {
    let tmp = workspace();
    let (stdout, stderr) = run(tmp.path(), &["--format", "json", "list", "rebase", "--limit", "2"]);
    let list: Value = serde_json::from_str(&stdout).unwrap();
    let ids: Vec<&str> = list["tasks"].as_array().unwrap().iter().map(|task| task["id"].as_str().unwrap()).collect();
    assert_eq!((ids, &list["total"]), (vec!["CM-4", "CM-3"], &json!(4)));
    assert!(!stdout.contains("only in a comment"), "{stdout}");
    let warning = stderr.lines().find(|line| line.contains("only in a comment")).unwrap_or_else(|| panic!("no hint: {stderr}"));
    let warning: Value = serde_json::from_str(warning).unwrap();
    assert_eq!((&warning["status"], &warning["message"]), (&json!("warning"), &json!(CLI)));
}

#[test]
fn list_without_a_reason_has_no_hint() {
    let tmp = workspace();
    for args in [
        // Fits on the page.
        &["rebase", "--limit", "4"][..],
        // Half of them, not more.
        &["merge", "--limit", "2"],
        // Limited to a field; an exclusion searches for nothing.
        &["comment:rebase", "--limit", "2"],
        &["comment:rebase -oauth", "--limit", "2"],
        // Already the best matches first.
        &["rebase", "--limit", "2", "--sort-by", "relevance"],
        &["rebase", "--limit", "2", "--sort-by", "best-match", "--all-repos"],
        &["rebase", "sort_by=relevance", "--limit", "2"],
        // No search.
        &["--limit", "2"],
    ] {
        let (stdout, stderr) = run(tmp.path(), &[&["list"], args].concat());
        assert!(stdout.contains("CM-"), "{args:?} lists tickets: {stdout}");
        assert!(!stderr.contains("only in a comment"), "{args:?}: {stderr}");
    }
}

#[test]
fn mcp_task_list_words_the_hint_with_its_own_parameters() {
    let tmp = workspace();
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", tmp.path().join(".tasks").to_str().unwrap());
    let message = |params: Value| tool_result(1, "task_list", &params)["message"].as_str().unwrap().to_string();
    for params in [json!({"search": "rebase", "limit": 2}), json!({"query": "rebase", "limit": 2})] {
        let text = message(params.clone());
        assert!(text.starts_with("Showing tasks 1–2 of 4") && text.ends_with(MCP), "{params}: {text}");
    }
    for params in [
        json!({"search": "rebase"}),
        json!({"search": "merge", "limit": 2}),
        json!({"search": "comment:rebase", "limit": 2}),
        json!({"search": "rebase", "limit": 2, "sort_by": "relevance"}),
    ] {
        let text = message(params.clone());
        assert!(text.contains("Showing") && !text.contains("only in a comment"), "{params}: {text}");
    }
}
