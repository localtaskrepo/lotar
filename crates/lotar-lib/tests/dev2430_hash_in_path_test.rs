//! DEV-2430: a `#` in a file's path is part of the path; only the part after
//! the last `#` can name lines.

use crate::common::cli::silent_in;
use crate::common::env_mutex::EnvVarGuard;
use crate::common::git::init_repo;
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::storage::manager::Storage;
use std::fs;
use std::path::{Path, PathBuf};

const FILE: &str = "C#/Program.cs";

/// A repository with `lines` in `C#/Program.cs`.
fn repository(lines: &str) -> (tempfile::TempDir, PathBuf) {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("abc");
    fs::create_dir_all(root.join(".tasks")).unwrap();
    fs::create_dir(root.join("C#")).unwrap();
    init_repo(&root);
    fs::write(root.join(FILE), lines).unwrap();
    (parent, root)
}

fn run(root: &Path, args: &[&str]) -> Result<String, String> {
    let output = silent_in(root).args(args).output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    if output.status.success() { Ok(text) } else { Err(text) }
}

fn references(root: &Path) -> Vec<String> {
    let found = Storage::new(&root.join(".tasks")).search(&Default::default());
    found.into_iter().flat_map(|(_, task)| task.references).filter_map(|entry| entry.code).collect()
}

/// A repository with a ticket, and the ticket's ID.
fn with_ticket(lines: &str) -> (tempfile::TempDir, PathBuf, String) {
    let (parent, root) = repository(lines);
    run(&root, &["add", "Read this"]).unwrap();
    let id = Storage::new(&root.join(".tasks")).search(&Default::default()).remove(0).0;
    (parent, root, id)
}

#[test]
fn reanchor_keeps_the_reference_of_a_live_comment() {
    let (_parent, root) = repository("class P {}\n// TODO: fix the parser\n");
    run(&root, &["scan"]).unwrap();
    assert_eq!(references(&root), ["C#/Program.cs#2"]);
    run(&root, &["scan", "--reanchor"]).unwrap();
    assert_eq!(references(&root), ["C#/Program.cs#2"]);

    let source = fs::read_to_string(root.join(FILE)).unwrap();
    fs::write(root.join(FILE), format!("using System;\n{source}")).unwrap();
    let output = run(&root, &["scan", "--reanchor"]).unwrap();
    assert_eq!(references(&root), ["C#/Program.cs#3"], "{output}");
    assert!(!output.contains("Removed dead anchor"), "{output}");

    fs::write(root.join(FILE), "class P {}\n").unwrap();
    run(&root, &["scan", "--reanchor"]).unwrap();
    assert!(references(&root).is_empty());
}

#[test]
fn code_references_are_added_and_removed_in_both_spellings() {
    let (_parent, root, id) = with_ticket("1\n2\n3\n");
    for (typed, saved, other) in [
        ("C#/Program.cs", "C#/Program.cs", "C#/Program.cs"),
        ("C#/Program.cs#2", "C#/Program.cs#2", "C#/Program.cs#L2"),
        ("C#/Program.cs#L2-L3", "C#/Program.cs#2-3", "C#/Program.cs#L2-L3"),
    ] {
        for removed in [saved, other] {
            run(&root, &["task", "reference", "add", "code", &id, typed]).unwrap();
            assert_eq!(references(&root), [saved], "{typed}");
            run(&root, &["task", "reference", "remove", "code", &id, removed]).unwrap();
            assert!(references(&root).is_empty(), "{removed}");
        }
    }
}

#[test]
fn a_file_named_as_typed_wins_over_a_line() {
    let (_parent, root, id) = with_ticket("1\n");
    for name in ["notes", "notes#1", "C#.md"] {
        fs::write(root.join(name), "1\n2\n3\n").unwrap();
    }
    for code in ["notes#1", "notes#1#2", "C#.md", "C#.md#3", "notes#2"] {
        run(&root, &["task", "reference", "add", "code", &id, code]).unwrap();
    }
    assert_eq!(references(&root), ["notes#1", "notes#1#2", "C#.md", "C#.md#3", "notes#2"]);
    for (code, path, line) in [("notes#1", "notes#1", 1), ("notes#1#2", "notes#1", 2), ("C#.md", "C#.md", 1), ("notes#2", "notes", 2)] {
        let snippet = lotar::services::reference_service::ReferenceService::snippet_for_code(&root, code, 0, 0).unwrap();
        assert_eq!((snippet.path.as_str(), snippet.highlight_start), (path, line), "{code}");
    }
}

/// `v#2.md` names a file, so removing it leaves line 2 of `v`.
#[test]
fn removing_a_file_with_digits_after_the_hash_leaves_other_references() {
    let (_parent, root, id) = with_ticket("1\n");
    for name in ["v", "v#2.md"] {
        fs::write(root.join(name), "1\n2\n").unwrap();
    }
    for code in ["v#2", "v#2.md"] {
        run(&root, &["task", "reference", "add", "code", &id, code]).unwrap();
    }
    run(&root, &["task", "reference", "remove", "code", &id, "v#2.md"]).unwrap();
    assert_eq!(references(&root), ["v#2"]);
}

#[test]
fn a_wrong_anchor_is_refused_and_the_ticket_stays() {
    let (_parent, root, id) = with_ticket("1\n2\n3\n");
    fs::write(root.join("f.txt"), "1\n2\n").unwrap();
    for (code, message) in [
        ("f.txt#abc", "Invalid line anchor '#abc'"),
        ("f.txt#0", "line numbers start at 1"),
        ("f.txt#9", "line 9 exceeds file length 2"),
        ("C#/Program.cs#abc", "Invalid line anchor '#abc'"),
        ("C#/Program.cs#0", "line numbers start at 1"),
        ("C#/Program.cs#9", "line 9 exceeds file length 3"),
        ("C#/Gone.cs", "Reference target not found"),
    ] {
        let error = run(&root, &["task", "reference", "add", "code", &id, code]).unwrap_err();
        assert!(error.contains(message), "{code}: {error}");
        assert!(references(&root).is_empty(), "{code}");
    }
}

#[test]
fn the_preview_returns_the_named_line() {
    let (_parent, root) = repository("one\ntwo\nthree\nfour\n");
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &root.join(".tasks").to_string_lossy());
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let request = HttpRequest {
        method: "GET".into(),
        path: "/api/references/snippet".into(),
        query: [("code", "C#/Program.cs#3"), ("context", "1")].map(|(key, value)| (key.to_string(), value.to_string())).into(),
        headers: Default::default(),
        body: Vec::new(),
    };
    let response = api.handle_request(&request);
    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(response.status, 200, "{body}");
    assert_eq!(body["data"]["path"], FILE);
    assert_eq!((&body["data"]["highlight_start"], &body["data"]["highlight_end"]), (&3.into(), &3.into()));
    assert_eq!(body["data"]["lines"][1], serde_json::json!({ "number": 3, "text": "three" }));
}
