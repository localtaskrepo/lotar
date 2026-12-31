//! `lotar task reference list` (DEV-2477): references with their kind, and
//! attachments with the path of their file.

use crate::common::{lotar_cmd, write_minimal_config};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const TASK: &str = "title: Listed
status: Todo
priority: Low
task_type: Feature
created: 2026-01-01T00:00:00Z
modified: 2026-01-01T00:00:00Z
";
const REFERENCES: &str = "references:
- attachment: shot.png
- link: https://example.com/a
- github: owner/repo#7
- attachment: gone.png
- code: src/a.rs#3
- jira: ABC-1
- file: src/a.rs
";

struct Workspace {
    temp: TempDir,
    store: PathBuf,
}

impl Workspace {
    /// TEST-1 has one reference of each kind and a missing file, TEST-2 none.
    /// The project keeps its attachments in a store of its own.
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let tasks = temp.path().join(".tasks");
        let project = tasks.join("TEST");
        let store = project.join("files");
        std::fs::create_dir_all(&store).unwrap();
        write_minimal_config(&tasks, "TEST", "");
        std::fs::write(project.join("config.yml"), "attachments:\n  dir: TEST/files\n").unwrap();
        std::fs::write(project.join("1.yml"), format!("{TASK}{REFERENCES}")).unwrap();
        std::fs::write(project.join("2.yml"), TASK).unwrap();
        std::fs::write(store.join("shot.png"), "png").unwrap();
        let store = store.canonicalize().unwrap();
        Self { temp, store }
    }

    fn tasks(&self) -> PathBuf {
        self.temp.path().join(".tasks")
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        lotar_cmd().unwrap().current_dir(self.temp.path()).arg("--tasks-dir").arg(self.tasks()).args(args).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    fn refused(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(!out.status.success(), "{args:?} succeeded");
        String::from_utf8(out.stderr).unwrap()
    }

    fn list(&self, extra: &[&str]) -> Vec<String> {
        let args = [&["task", "reference", "list", "TEST-1"], extra].concat();
        self.ok(&args).lines().map(canonical_store).collect()
    }
}

/// A missing file's path isn't resolved, so on macOS it lacks `/private`.
fn canonical_store(line: &str) -> String {
    match line.split_once("missing: ") {
        Some((start, path)) => format!("{start}missing: {}", canonical_parent(path)),
        None => line.to_string(),
    }
}

fn canonical_parent(path: &str) -> String {
    let path = Path::new(path);
    assert!(path.is_absolute(), "{path:?}");
    path.parent().unwrap().canonicalize().unwrap().join(path.file_name().unwrap()).display().to_string()
}

#[test]
fn every_reference_prints_with_its_kind_in_the_order_of_show() {
    let ws = Workspace::new();
    let listed = ws.list(&[]);
    assert_eq!(
        listed,
        [
            format!("attachment: shot.png  {}", ws.store.join("shot.png").display()),
            "link: https://example.com/a".to_string(),
            "github: owner/repo#7".to_string(),
            format!("attachment: gone.png  missing: {}", ws.store.join("gone.png").display()),
            "code: src/a.rs#3".to_string(),
            "jira: ABC-1".to_string(),
            "file: src/a.rs".to_string(),
        ]
    );
    let show = ws.ok(&["show", "TEST-1"]);
    let shown: Vec<_> = show.lines().skip_while(|line| *line != "References").skip(1).map(str::trim).collect();
    let without_paths: Vec<_> = listed.iter().map(|line| line.split("  ").next().unwrap()).collect();
    assert_eq!(without_paths, shown);
}

#[test]
fn kind_limits_the_list_and_an_unknown_one_is_refused() {
    let ws = Workspace::new();
    let some = ["link: https://example.com/a", "code: src/a.rs#3"];
    assert_eq!(ws.list(&["--kind", "code,link"]), some);
    assert_eq!(ws.list(&["--kind", "code", "--kind", "LINK"]), some);
    assert_eq!(ws.list(&["--kind", "attachment"]).len(), 2);

    let error = ws.refused(&["task", "reference", "list", "TEST-1", "--kind", "picture"]);
    for kind in ["link", "file", "code", "attachment", "jira", "github"] {
        assert!(error.contains(kind), "{kind} in {error}");
    }
}

#[test]
fn json_has_the_same_references() {
    let ws = Workspace::new();
    let text = ws.ok(&["--format", "json", "task", "reference", "list", "TEST-1", "--kind", "attachment,link"]);
    let mut value: Value = serde_json::from_str(&text).unwrap();
    let missing = canonical_parent(value["references"][2]["path"].as_str().unwrap());
    value["references"][2]["path"] = json!(missing);
    assert_eq!(
        value,
        json!({
            "task_id": "TEST-1",
            "references": [
                { "kind": "attachment", "value": "shot.png", "path": ws.store.join("shot.png"), "exists": true },
                { "kind": "link", "value": "https://example.com/a" },
                { "kind": "attachment", "value": "gone.png", "path": ws.store.join("gone.png"), "exists": false },
            ],
        })
    );
    let none: Value = serde_json::from_str(&ws.ok(&["--format", "json", "task", "reference", "list", "TEST-2"])).unwrap();
    assert_eq!(none, json!({ "task_id": "TEST-2", "references": [] }));
}

#[test]
fn no_references_is_said_and_an_unknown_ticket_fails_as_in_show() {
    let ws = Workspace::new();
    let out = ws.run(&["task", "reference", "list", "TEST-2"]);
    assert!(out.status.success());
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(said.contains("No references for TEST-2."), "{said}");

    assert_eq!(ws.refused(&["task", "reference", "list", "TEST-99"]), ws.refused(&["show", "TEST-99"]));
}

#[test]
fn archived_tickets_list_and_a_missing_store_is_not_created() {
    let ws = Workspace::new();
    let before = ws.list(&[]);
    ws.ok(&["task", "archive", "TEST-1"]);
    assert_eq!(ws.list(&[]), before);

    std::fs::remove_dir_all(&ws.store).unwrap();
    let listed = ws.ok(&["task", "reference", "list", "TEST-1", "--kind", "attachment"]);
    assert_eq!(listed.matches("  missing: ").count(), 2, "{listed}");
    assert!(!ws.store.exists());
}
