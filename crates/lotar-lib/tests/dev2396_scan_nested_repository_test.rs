//! DEV-2396: a scan names a file in a nested repository from the root of the
//! repository the scan runs in, and looks the reference up from there too.

use crate::common::cli::{Run, silent_in};
use crate::common::git::{git, init_repo};
use std::fs;
use std::path::{Path, PathBuf};

const NESTED: &str = "vendor/sub/a.ts#1";

/// `r/` with `a.ts`, and the repository `r/vendor/sub/` with a comment in its
/// own `a.ts`. The folder around `r/` is in no repository.
struct Nested {
    parent: tempfile::TempDir,
    root: PathBuf,
    sub: PathBuf,
}

impl Nested {
    fn new() -> Self {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("r");
        let sub = root.join("vendor/sub");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir(root.join(".tasks")).unwrap();
        init_repo(&root);
        init_repo(&sub);
        fs::write(root.join("a.ts"), "let outer = 1;\n").unwrap();
        fs::write(sub.join("a.ts"), "// TODO: nested\n").unwrap();
        Self { parent, root, sub }
    }

    fn scan_in(&self, dir: &Path, args: &[&str]) -> serde_json::Value {
        scan(dir, &self.root.join(".tasks"), args)
    }

    fn references(&self) -> Vec<String> {
        references(&self.root.join(".tasks"))
    }
}

fn scan(dir: &Path, tasks: &Path, args: &[&str]) -> serde_json::Value {
    silent_in(dir).json_ok(&[&["--format", "json", "scan", "--tasks-dir", tasks.to_str().unwrap()], args].concat())
}

/// The code references of every ticket, sorted.
fn references(tasks: &Path) -> Vec<String> {
    let found = lotar::storage::manager::Storage::new(tasks).search(&Default::default());
    let mut codes: Vec<String> = found.into_iter().flat_map(|(_, task)| task.references).filter_map(|entry| entry.code).collect();
    codes.sort();
    codes
}

#[test]
fn a_scan_from_the_outer_root_names_the_nested_file() {
    let absolute = |repo: &Nested| repo.sub.display().to_string();
    let paths: [fn(&Nested) -> Vec<String>; 3] = [|_| vec![], |_| vec!["vendor/sub".into()], |repo| vec![repo.sub.display().to_string()]];
    for paths in paths {
        let repo = Nested::new();
        let paths = paths(&repo);
        let args: Vec<&str> = paths.iter().map(String::as_str).collect();
        assert_eq!(repo.scan_in(&repo.root, &args)["findings"][0]["file"], "vendor/sub/a.ts", "{args:?}");
        assert_eq!(repo.references(), [NESTED], "{args:?}");
        repo.scan_in(&repo.root, &args);
        assert_eq!(repo.references(), [NESTED], "second scan {args:?}");
        repo.scan_in(&repo.root, &[&args[..], &["--reanchor"]].concat());
        assert_eq!(repo.references(), [NESTED], "--reanchor {args:?}");

        // The comment moves: its one reference follows.
        fs::write(repo.sub.join("a.ts"), format!("let b = 1;\n{}", fs::read_to_string(repo.sub.join("a.ts")).unwrap())).unwrap();
        repo.scan_in(&repo.root, &[&absolute(&repo)]);
        assert_eq!(repo.references(), ["vendor/sub/a.ts#2"], "moved {args:?}");
    }
}

#[test]
fn the_rest_scan_names_the_nested_file_the_same_way() {
    let repo = Nested::new();
    let resolver = lotar::workspace::TasksDirectoryResolver::resolve(repo.root.join(".tasks").to_str(), None).unwrap();
    for paths in [vec![], vec![repo.sub.clone()]] {
        let request = serde_json::from_value(serde_json::json!({ "paths": paths, "reanchor": true })).unwrap();
        let response = lotar::services::scan_service::ScanService::run(&resolver, request).unwrap();
        assert_eq!(response.entries[0].code_reference, NESTED);
        assert_eq!(repo.references(), [NESTED]);
    }
}

#[test]
fn a_scan_inside_the_nested_repository_counts_from_its_root() {
    for reanchor in [&[][..], &["--reanchor"]] {
        let repo = Nested::new();
        repo.scan_in(&repo.sub, reanchor);
        assert_eq!(repo.references(), ["a.ts#1"]);
        repo.scan_in(&repo.sub, &[&[repo.sub.to_str().unwrap()], reanchor].concat());
        assert_eq!(repo.references(), ["a.ts#1"]);
    }
}

#[test]
fn a_scan_in_a_worktree_nested_in_the_main_checkout_counts_from_the_worktree() {
    let repo = Nested::new();
    git(&repo.root, &["add", "a.ts"]);
    git(&repo.root, &["commit", "-qm", "one"]);
    git(&repo.root, &["worktree", "add", "-q", "trees/one"]);
    let worktree = repo.root.join("trees/one");
    fs::write(worktree.join("a.ts"), "// TODO: in the worktree\n").unwrap();
    for args in [&[][..], &["."], &[worktree.to_str().unwrap()], &["--reanchor"]] {
        repo.scan_in(&worktree, args);
        assert_eq!(repo.references(), ["a.ts#1"], "{args:?}");
    }
}

/// The tasks' repository counts when the scan runs in one around it.
#[test]
fn a_scan_for_the_tasks_of_the_nested_repository_counts_from_its_root() {
    let repo = Nested::new();
    let tasks = repo.sub.join(".tasks");
    fs::create_dir(&tasks).unwrap();
    fs::write(repo.root.join("b.ts"), "// TODO: outer\n").unwrap();
    for args in [&[][..], &["vendor/sub"], &["--reanchor"]] {
        scan(&repo.root, &tasks, args);
        assert_eq!(references(&tasks), ["a.ts#1", "b.ts#1"], "{args:?}");
    }
}

#[test]
fn reanchor_from_the_folder_around_the_repository_keeps_live_references() {
    let repo = Nested::new();
    fs::create_dir(repo.root.join("src")).unwrap();
    fs::write(repo.root.join("src/g.ts"), "// TODO: live\n").unwrap();
    // In no repository: its reference counts from the working folder.
    fs::create_dir(repo.parent.path().join("plain")).unwrap();
    fs::write(repo.parent.path().join("plain/p.ts"), "// TODO: plain\n").unwrap();
    for _ in 0..2 {
        repo.scan_in(repo.parent.path(), &["--reanchor"]);
        assert_eq!(repo.references(), ["plain/p.ts#1", "src/g.ts#1", NESTED]);
    }
    fs::write(repo.root.join("src/g.ts"), "let gone = 1;\n").unwrap();
    repo.scan_in(repo.parent.path(), &["--reanchor"]);
    assert_eq!(repo.references(), ["plain/p.ts#1", NESTED]);
}

const LIVE: &str = "// TODO: here\n";
const PLAIN: &str = "let plain = 1;\n";

/// `r/` with the tasks in `r/vendor/sub/`; both repositories have an `a.ts`.
fn same_names(outer: &str, inner: &str) -> (Nested, PathBuf) {
    let repo = Nested::new();
    let tasks = repo.sub.join(".tasks");
    fs::create_dir(&tasks).unwrap();
    fs::write(repo.root.join("a.ts"), outer).unwrap();
    fs::write(repo.sub.join("a.ts"), inner).unwrap();
    (repo, tasks)
}

/// The references as an earlier release saved them.
fn rename_reference(tasks: &Path, from: &str, to: &str) {
    let found = lotar::storage::manager::Storage::new(tasks).search(&Default::default());
    let (id, _) = found.into_iter().find(|(_, task)| task.references.iter().any(|entry| entry.code.as_deref() == Some(from))).unwrap();
    let change = |task: &mut lotar::storage::task::Task| {
        for entry in task.references.iter_mut().filter(|entry| entry.code.as_deref() == Some(from)) {
            entry.code = Some(to.into());
        }
        Ok(true)
    };
    lotar::storage::manager::Storage::new(tasks).mutate_task(&id, change).unwrap();
}

#[test]
fn an_outer_file_named_like_an_inner_one_gets_a_path_of_its_own() {
    let (repo, tasks) = same_names(LIVE, PLAIN);
    for args in [&[][..], &["vendor/sub", "--reanchor"], &["--reanchor"], &["a.ts", "--reanchor"], &[]] {
        scan(&repo.root, &tasks, args);
        assert_eq!(references(&tasks), ["../../a.ts#1"], "{args:?}");
    }
    let (repo, tasks) = same_names(LIVE, LIVE);
    for args in [&["--reanchor"][..], &["vendor/sub", "--reanchor"], &["--reanchor"]] {
        scan(&repo.root, &tasks, args);
        assert_eq!(references(&tasks), ["../../a.ts#1", "a.ts#1"], "{args:?}");
    }
    // Only the outer comment goes: only its reference does.
    fs::write(repo.root.join("a.ts"), PLAIN).unwrap();
    scan(&repo.root, &tasks, &["vendor/sub", "--reanchor"]);
    assert_eq!(references(&tasks), ["../../a.ts#1", "a.ts#1"]);
    scan(&repo.root, &tasks, &["--reanchor"]);
    assert_eq!(references(&tasks), ["a.ts#1"]);
}

#[test]
fn a_file_beside_the_tasks_repository_gets_a_path_of_its_own() {
    let repo = Nested::new();
    let parent = repo.parent.path();
    fs::write(parent.join("a.ts"), LIVE).unwrap();
    for args in [&[][..], &["r", "--reanchor"], &["--reanchor"]] {
        repo.scan_in(parent, args);
        let expected: &[&str] = &["../a.ts#1", NESTED];
        assert_eq!(repo.references(), expected, "{args:?}");
    }
}

#[test]
fn an_ambiguous_reference_stays_while_one_of_its_files_has_the_comment() {
    for (args, expected) in [(&["vendor/sub", "--reanchor"][..], "a.ts#1"), (&["--reanchor"], "../../a.ts#1"), (&["a.ts"], "../../a.ts#1")] {
        let (repo, tasks) = same_names(LIVE, PLAIN);
        scan(&repo.root, &tasks, &[]);
        rename_reference(&tasks, "../../a.ts#1", "a.ts#1");
        scan(&repo.root, &tasks, args);
        assert_eq!(references(&tasks), [expected], "{args:?}");

        fs::write(repo.root.join("a.ts"), PLAIN).unwrap();
        scan(&repo.root, &tasks, &["--reanchor"]);
        assert!(references(&tasks).is_empty(), "no file has the comment: {args:?}");
    }
}

/// Run inside the nested repository, the tasks' repository only names files.
#[test]
fn reanchor_in_the_nested_repository_keeps_live_references_of_the_outer_one() {
    let (repo, _) = same_names(LIVE, PLAIN);
    repo.scan_in(&repo.root, &[]);
    assert_eq!(repo.references(), ["a.ts#1"]);
    for args in [&["--reanchor"][..], &[".", "--reanchor"]] {
        repo.scan_in(&repo.sub, args);
        assert_eq!(repo.references(), ["a.ts#1"], "{args:?}");
    }
}

#[test]
fn a_reference_to_an_outer_file_follows_its_rename() {
    let (repo, tasks) = same_names(LIVE, PLAIN);
    git(&repo.root, &["add", "a.ts"]);
    git(&repo.root, &["commit", "-qm", "one"]);
    scan(&repo.root, &tasks, &[]);
    git(&repo.root, &["mv", "a.ts", "c.ts"]);
    scan(&repo.root, &tasks, &["c.ts", "--reanchor"]);
    assert_eq!(references(&tasks), ["c.ts#1"]);
}

/// The path may belong to the file outside the scan, so only a scan of both
/// places can tell that it is dead.
#[test]
fn a_narrow_scan_keeps_the_reference_of_an_outer_file_that_moved() {
    for inner in [None, Some(PLAIN)] {
        let (repo, tasks) = same_names(PLAIN, PLAIN);
        fs::write(repo.root.join("b.ts"), LIVE).unwrap();
        scan(&repo.root, &tasks, &[]);
        assert_eq!(references(&tasks), ["b.ts#1"]);
        fs::rename(repo.root.join("b.ts"), repo.root.join("c.ts")).unwrap();
        if let Some(inner) = inner {
            fs::write(repo.sub.join("b.ts"), inner).unwrap();
        }
        scan(&repo.root, &tasks, &["vendor/sub", "--reanchor"]);
        assert_eq!(references(&tasks), ["b.ts#1"], "narrow scan, inner file {inner:?}");
        scan(&repo.root, &tasks, &["--reanchor"]);
        assert_eq!(references(&tasks), ["c.ts#1"], "full scan, inner file {inner:?}");
    }
}

#[test]
fn a_narrow_scan_in_the_nested_repository_keeps_the_reference_of_an_outer_file_that_moved() {
    let (repo, _) = same_names(LIVE, PLAIN);
    repo.scan_in(&repo.root, &[]);
    fs::rename(repo.root.join("a.ts"), repo.root.join("c.ts")).unwrap();
    repo.scan_in(&repo.sub, &[".", "--reanchor"]);
    assert_eq!(repo.references(), ["a.ts#1"]);
    repo.scan_in(&repo.root, &["--reanchor"]);
    assert_eq!(repo.references(), ["c.ts#1"]);
}

/// A path that fits one place only is still removed by a narrow scan.
#[test]
fn a_narrow_scan_removes_a_dead_reference_under_its_path() {
    let repo = Nested::new();
    repo.scan_in(&repo.root, &[]);
    fs::remove_file(repo.sub.join("a.ts")).unwrap();
    repo.scan_in(&repo.root, &["vendor/sub", "--reanchor"]);
    assert!(repo.references().is_empty());
}
