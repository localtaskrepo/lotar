//! DEV-2401: a scan of a repository that is neither the current one nor the
//! one of the tasks names its files by a path that leads to them.

use crate::common::cli::{Run, silent_in};
use crate::common::git::init_repo;
use std::fs;
use std::path::{Path, PathBuf};

const LIVE: &str = "// TODO: here\n";
const PLAIN: &str = "let plain = 1;\n";

/// A folder in no repository.
struct Folder {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

impl Folder {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("top");
        fs::create_dir(&root).unwrap();
        Self { _temp: temp, root }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn repository(&self, name: &str, code: &str) -> PathBuf {
        let repo = self.path(name);
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join("a.ts"), code).unwrap();
        repo
    }

    /// The tasks folder in `name`.
    fn tasks(&self, name: &str) -> PathBuf {
        let tasks = self.path(name).join(".tasks");
        fs::create_dir_all(&tasks).unwrap();
        tasks
    }
}

fn scan(dir: &Path, tasks: &Path, args: &[&str]) -> serde_json::Value {
    silent_in(dir).json_ok(&[&["--format", "json", "scan", "--tasks-dir", tasks.to_str().unwrap()], args].concat())
}

fn rest_scan(tasks: &Path, paths: &[&Path]) -> String {
    let resolver = lotar::workspace::TasksDirectoryResolver::resolve(tasks.to_str(), None).unwrap();
    let request = serde_json::from_value(serde_json::json!({ "paths": paths, "reanchor": true })).unwrap();
    let response = lotar::services::scan_service::ScanService::run(&resolver, request).unwrap();
    response.entries[0].code_reference.clone()
}

/// The code references of every ticket, sorted.
fn references(tasks: &Path) -> Vec<String> {
    let found = lotar::storage::manager::Storage::new(tasks).search(&Default::default());
    let mut codes: Vec<String> = found.into_iter().flat_map(|(_, task)| task.references).filter_map(|entry| entry.code).collect();
    codes.sort();
    codes
}

/// Scan `target` from `dir`, by its absolute and its relative path: the only
/// reference is `expected`, and `--reanchor` keeps it.
fn assert_named(dir: &Path, tasks: &Path, target: &Path, relative: &str, expected: &str) {
    let absolute = target.to_str().unwrap();
    for args in [&[absolute][..], &[absolute, "--reanchor"], &[relative], &[relative, "--reanchor"], &["--reanchor"]] {
        scan(dir, tasks, args);
        assert_eq!(references(tasks), [expected], "{args:?} in {}", dir.display());
    }
}

/// The ticket's case: `w/.tasks` in no repository, a scan of `w/api` in `w/web`.
#[test]
fn a_repository_beside_the_current_one_counts_from_the_folder_of_the_tasks() {
    let folder = Folder::new();
    let tasks = folder.tasks("w");
    let api = folder.repository("w/api", LIVE);
    let web = folder.repository("w/web", PLAIN);
    fs::create_dir(web.join("src")).unwrap();
    assert_named(&web, &tasks, &api, "../api", "api/a.ts#1");
    assert_named(&web.join("src"), &tasks, &api, "../../api", "api/a.ts#1");
    // A scan of the whole folder names the file the same way.
    scan(&folder.path("w"), &tasks, &["--reanchor"]);
    assert_eq!(references(&tasks), ["api/a.ts#1"]);

    // The comment moves, then goes: its reference follows.
    let moved = format!("let b = 1;\n{}", fs::read_to_string(api.join("a.ts")).unwrap());
    fs::write(api.join("a.ts"), moved).unwrap();
    scan(&web, &tasks, &[api.to_str().unwrap()]);
    assert_eq!(references(&tasks), ["api/a.ts#2"]);
    fs::write(api.join("a.ts"), PLAIN).unwrap();
    scan(&web, &tasks, &["--reanchor"]);
    assert!(references(&tasks).is_empty());
}

fn absolute_reference(repo: &Path) -> String {
    format!("{}#1", fs::canonicalize(repo.join("a.ts")).unwrap().display())
}

/// The current repository has a file at the path that counts from the tasks.
/// The path from the current repository leads there from the tasks too.
#[test]
fn a_path_that_names_a_file_of_the_current_repository_counts_from_there() {
    let folder = Folder::new();
    let tasks = folder.tasks("w");
    let api = folder.repository("w/api", LIVE);
    let web = folder.repository("web", PLAIN);
    fs::create_dir(web.join("api")).unwrap();
    fs::write(web.join("api/a.ts"), PLAIN).unwrap();
    assert_named(&web, &tasks, &api, "../w/api", "../w/api/a.ts#1");
    scan(&folder.path("w"), &tasks, &["--reanchor"]);
    assert_eq!(references(&tasks), ["api/a.ts#1"]);
}

/// No relative path leads to the file from both places: a later scan from the
/// folder of the tasks must not take the reference for a dead one.
#[test]
fn a_path_that_works_from_the_current_repository_only_is_absolute() {
    for (api, relative, from_tasks) in [("api", "../../api", "../api/a.ts#1"), ("w/api", "../api", "api/a.ts#1")] {
        let folder = Folder::new();
        let tasks = folder.tasks("w");
        let web = folder.repository("w/web", PLAIN);
        let api = folder.repository(api, LIVE);
        // What the path from the tasks names when read from `w/web`.
        let taken = web.join(from_tasks.trim_end_matches("#1"));
        if !taken.exists() {
            fs::create_dir_all(taken.parent().unwrap()).unwrap();
            fs::write(&taken, PLAIN).unwrap();
        }
        assert_named(&web, &tasks, &api, relative, &absolute_reference(&api));
        scan(&folder.path("w"), &tasks, &["--reanchor"]);
        assert_eq!(references(&tasks), [from_tasks]);
        scan(&web, &tasks, &["--reanchor"]);
        assert_eq!(references(&tasks), [from_tasks]);
    }
}

/// Neither the current repository nor the one of the tasks, at other depths.
#[test]
fn a_third_repository_counts_from_the_repository_of_the_tasks() {
    let folder = Folder::new();
    folder.repository("deep/down/project", PLAIN);
    let tasks = folder.tasks("deep/down/project");
    let api = folder.repository("api", LIVE);
    let web = folder.repository("web", PLAIN);
    let expected = "../../../api/a.ts#1";
    assert_named(&web, &tasks, &api, "../api", expected);
    assert_named(&folder.path("deep/down/project"), &tasks, &api, "../../../api", expected);
    assert_named(&folder.root, &tasks, &api, "api", expected);
}

#[test]
fn a_scan_outside_any_repository_counts_from_the_folder_of_the_tasks() {
    let folder = Folder::new();
    let tasks = folder.tasks("w");
    let api = folder.repository("api", LIVE);
    fs::create_dir_all(folder.path("plain/deep")).unwrap();
    for (dir, relative) in [("w", "../api"), ("", "api"), ("plain/deep", "../../api")] {
        assert_named(&folder.path(dir), &tasks, &api, relative, "../api/a.ts#1");
    }
}

/// References also count from the working folder there: a path that names
/// another file from it is no use.
#[test]
fn a_path_that_names_another_file_from_the_working_folder_is_absolute() {
    let folder = Folder::new();
    let tasks = folder.tasks("w");
    let api = folder.repository("api", LIVE);
    folder.repository("plain/api", PLAIN);
    let deep = folder.path("plain/deep");
    fs::create_dir(&deep).unwrap();
    assert_named(&deep, &tasks, &api, "../../api", &absolute_reference(&api));
}

#[test]
fn the_rest_scan_names_a_file_of_another_repository_the_same_way() {
    let folder = Folder::new();
    let api = folder.repository("api", LIVE);
    folder.repository("project", PLAIN);
    for tasks in [folder.tasks("project"), folder.tasks("w")] {
        fs::write(api.join("a.ts"), LIVE).unwrap();
        for _ in 0..2 {
            assert_eq!(rest_scan(&tasks, &[&api]), "../api/a.ts#1");
            assert_eq!(references(&tasks), ["../api/a.ts#1"]);
        }
    }
}

/// Files of the current repository and of the tasks' one, as before.
#[test]
fn files_of_the_current_and_the_tasks_repository_count_from_their_roots() {
    let folder = Folder::new();
    let project = folder.repository("project", LIVE);
    let tasks = folder.tasks("project");
    let web = folder.repository("web", PLAIN);
    fs::write(web.join("b.ts"), LIVE).unwrap();
    for args in [&[project.to_str().unwrap(), web.to_str().unwrap()][..], &["--reanchor"]] {
        scan(&web, &tasks, args);
        assert_eq!(references(&tasks), ["a.ts#1", "b.ts#1"], "{args:?}");
    }
}
