//! DEV-2392: a scan saves code references relative to the repository root,
//! whatever folder it runs in.

use crate::common::cli::{Run, silent_in};
use crate::common::git::{git, init_repo};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

struct Repo {
    /// Holds the repository, and is in none itself.
    parent: tempfile::TempDir,
    root: PathBuf,
}

impl Repo {
    /// `r5/` with `src/g.ts` (one comment on line 2) and an empty `other/`.
    fn new() -> Self {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("r5");
        for dir in ["src", "other", ".tasks"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        init_repo(&root);
        fs::write(root.join("src/g.ts"), "let a = 1;\n// TODO: one\n").unwrap();
        Self { parent, root }
    }

    /// Scan in `dir` (relative to the repository) and return the JSON output.
    fn scan(&self, dir: &str, args: &[&str]) -> Value {
        self.scan_in(&self.root.join(dir), args)
    }

    fn scan_in(&self, dir: &Path, args: &[&str]) -> Value {
        let tasks = self.root.join(".tasks");
        silent_in(dir).json_ok(&[&["--format", "json", "scan", "--tasks-dir", tasks.to_str().unwrap()], args].concat())
    }

    /// The title and code references of every ticket.
    fn tickets(&self) -> Vec<(String, Vec<String>)> {
        let storage = lotar::storage::manager::Storage::new(&self.root.join(".tasks"));
        let tasks = storage.search(&Default::default());
        tasks.into_iter().map(|(_, task)| (task.title, task.references.into_iter().filter_map(|entry| entry.code).collect())).collect()
    }

    fn references(&self) -> Vec<String> {
        self.tickets().into_iter().flat_map(|(_, codes)| codes).collect()
    }

    /// Push the comment in `src/g.ts` one line down.
    fn move_comment(&self) {
        let file = self.root.join("src/g.ts");
        fs::write(&file, format!("// first\n{}", fs::read_to_string(&file).unwrap())).unwrap();
    }
}

/// Folder to scan in, and the paths given.
const SUBFOLDER_SCANS: [(&str, &str); 7] =
    [("src", "g.ts"), ("src", "."), ("src", "./g.ts"), ("other", "../src"), ("other", "../src/g.ts"), ("", "src"), ("", "./src")];

#[test]
fn a_scan_in_any_folder_saves_the_path_from_the_repository_root() {
    for (dir, path) in SUBFOLDER_SCANS {
        let repo = Repo::new();
        // The same name in the root: a wrong path would name this file.
        fs::write(repo.root.join("g.ts"), "let root = 1;\nlet b = 2;\n").unwrap();
        let output = repo.scan(dir, &[path]);
        assert_eq!(output["findings"][0]["file"], "src/g.ts", "{dir}: scan {path}");
        assert_eq!(repo.references(), ["src/g.ts#2"], "{dir}: scan {path}");
    }
}

#[test]
fn a_scan_from_outside_the_repository_saves_the_path_from_its_root() {
    let repo = Repo::new();
    for expected in ["src/g.ts#2", "src/g.ts#3"] {
        let output = repo.scan_in(repo.parent.path(), &["r5/src", "--reanchor"]);
        assert_eq!(output["findings"][0]["file"], "src/g.ts");
        assert_eq!(repo.references(), [expected]);
        repo.move_comment();
    }
}

#[test]
fn a_known_reference_gets_no_second_one_and_moves_with_its_comment() {
    let repo = Repo::new();
    repo.scan("", &["src"]);
    for (dir, path) in SUBFOLDER_SCANS {
        assert_eq!(repo.scan(dir, &[path])["findings"][0]["status"], "skipped", "{dir}: scan {path}");
    }
    assert_eq!(repo.references(), ["src/g.ts#2"]);
    for (line, (dir, path)) in (3..).zip(SUBFOLDER_SCANS) {
        repo.move_comment();
        repo.scan(dir, &[path]);
        assert_eq!(repo.references(), [format!("src/g.ts#{line}")], "{dir}: scan {path}");
    }
}

#[test]
fn mentions_titles_and_file_lists_use_the_same_path() {
    let repo = Repo::new();
    fs::write(repo.root.join("src/g.ts"), "let a = 1;\n// TODO:\n").unwrap();
    fs::write(repo.root.join("src/partial.py"), "x = 'never closed\n").unwrap();
    fs::write(repo.root.join("src/unread.js"), b"// caf\xe9\n").unwrap();
    let output = repo.scan("src", &["."]);
    assert_eq!(output["partial_files"][0]["file"], "src/partial.py", "{output}");
    assert_eq!(output["unread_files"][0]["file"], "src/unread.js", "{output}");
    assert_eq!(repo.tickets(), [("TODO in src/g.ts:2".to_string(), vec!["src/g.ts#2".to_string()])]);

    let id = output["findings"][0]["task_id"].as_str().unwrap();
    fs::write(repo.root.join("src/mention.ts"), format!("// see {id}\n")).unwrap();
    repo.scan("other", &["../src/mention.ts"]);
    assert_eq!(repo.references(), ["src/g.ts#2", "src/mention.ts#1"]);
}

#[test]
fn a_file_in_no_repository_keeps_the_path_as_given() {
    let repo = Repo::new();
    fs::create_dir(repo.parent.path().join("shared")).unwrap();
    fs::write(repo.parent.path().join("shared/x.ts"), "// TODO: outside\n").unwrap();
    repo.scan("", &["../shared"]);
    assert_eq!(repo.references(), ["../shared/x.ts#1"]);

    let plain = Repo::new();
    fs::remove_dir_all(plain.root.join(".git")).unwrap();
    assert_eq!(plain.scan("src", &["."])["findings"][0]["file"], "./g.ts");
    assert_eq!(plain.references(), ["./g.ts#2"]);
}

#[test]
fn an_absolute_path_and_the_rest_scan_save_the_path_from_the_root() {
    let repo = Repo::new();
    let source = repo.root.join("src").display().to_string();
    repo.scan("other", &[&source]);
    assert_eq!(repo.references(), ["src/g.ts#2"]);

    let repo = Repo::new();
    let resolver = lotar::workspace::TasksDirectoryResolver::resolve(repo.root.join(".tasks").to_str(), None).unwrap();
    let request = serde_json::from_value(serde_json::json!({ "paths": [repo.root.join("src")] })).unwrap();
    let response = lotar::services::scan_service::ScanService::run(&resolver, request).unwrap();
    assert_eq!(response.entries[0].code_reference, "src/g.ts#2");
    assert_eq!(repo.references(), ["src/g.ts#2"]);
}

/// The path is resolved as the system does: `link/..` is the parent of the
/// folder the link names.
#[cfg(unix)]
#[test]
fn a_parent_folder_behind_a_symlink_is_the_real_one() {
    let repo = Repo::new();
    fs::create_dir_all(repo.root.join("deep/inner")).unwrap();
    fs::write(repo.root.join("deep/h.ts"), "// TODO: deep\n").unwrap();
    std::os::unix::fs::symlink(repo.root.join("deep/inner"), repo.root.join("link")).unwrap();
    repo.scan("", &["link/../h.ts"]);
    assert_eq!(repo.references(), ["deep/h.ts#1"]);
}

#[test]
fn only_reanchor_removes_wrong_references_saved_earlier() {
    let repo = Repo::new();
    repo.scan("", &["src"]);
    git(&repo.root, &["add", "-A"]);
    let mut storage = lotar::storage::manager::Storage::new(&repo.root.join(".tasks"));
    let (id, mut task) = storage.search(&Default::default()).remove(0);
    let wrong = ["g.ts#2", "./g.ts#2", "r5/src/g.ts#2"];
    for code in wrong {
        task.references.push(lotar::types::ReferenceEntry { code: Some(code.into()), ..Default::default() });
    }
    storage.edit(&id, &task).unwrap();

    repo.scan("", &[]);
    repo.scan("src", &["."]);
    assert_eq!(repo.references(), [&["src/g.ts#2"], &wrong[..]].concat());
    repo.scan("", &["--reanchor"]);
    assert_eq!(repo.references(), ["src/g.ts#2"]);
}
