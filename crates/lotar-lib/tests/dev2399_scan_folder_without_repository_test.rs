//! DEV-2399: the tasks are in no git repository, but the code below them is. A
//! scan names files from the folder that holds the tasks.

use crate::common::cli::{Run, silent_in};
use crate::common::git::init_repo;
use std::fs;
use std::path::{Path, PathBuf};

const API: &str = "api/a.ts#1";

/// The folder `w/` with `.tasks`, in no repository, and the repository
/// `w/api/` with a comment in `a.ts`.
struct Folder {
    _parent: tempfile::TempDir,
    root: PathBuf,
}

impl Folder {
    fn new() -> Self {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("w");
        fs::create_dir_all(root.join(".tasks")).unwrap();
        let folder = Self { _parent: parent, root };
        folder.add_repository("api", "// TODO: x\n");
        folder
    }

    fn add_repository(&self, name: &str, code: &str) {
        let repo = self.root.join(name);
        fs::create_dir(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join("a.ts"), code).unwrap();
    }

    fn scan_in(&self, dir: &Path, args: &[&str]) -> serde_json::Value {
        scan(dir, self.root.join(".tasks").to_str().unwrap(), args)
    }

    /// The code references of every ticket, sorted.
    fn references(&self) -> Vec<String> {
        let found = lotar::storage::manager::Storage::new(&self.root.join(".tasks")).search(&Default::default());
        let mut codes: Vec<String> = found.into_iter().flat_map(|(_, task)| task.references).filter_map(|entry| entry.code).collect();
        codes.sort();
        codes
    }
}

fn scan(dir: &Path, tasks_dir: &str, args: &[&str]) -> serde_json::Value {
    silent_in(dir).json_ok(&[&["--format", "json", "scan", "--tasks-dir", tasks_dir], args].concat())
}

#[test]
fn a_scan_names_files_from_the_folder_that_holds_the_tasks() {
    let absolute = |folder: &Folder| vec![folder.root.join("api").display().to_string()];
    let paths: [fn(&Folder) -> Vec<String>; 4] = [|_| vec![], |_| vec!["api".into()], |_| vec!["api/a.ts".into()], absolute];
    for paths in paths {
        let folder = Folder::new();
        let paths = paths(&folder);
        let args: Vec<&str> = paths.iter().map(String::as_str).collect();
        assert_eq!(folder.scan_in(&folder.root, &args)["findings"][0]["file"], "api/a.ts", "{args:?}");
        assert_eq!(folder.references(), [API], "{args:?}");
        folder.scan_in(&folder.root, &args);
        assert_eq!(folder.references(), [API], "second scan {args:?}");
        folder.scan_in(&folder.root, &[&args[..], &["--reanchor"]].concat());
        assert_eq!(folder.references(), [API], "--reanchor {args:?}");
    }
}

#[test]
fn files_with_the_same_name_in_two_repositories_get_their_own_paths() {
    let folder = Folder::new();
    folder.add_repository("web", "// TODO: y\n");
    for args in [&[][..], &["--reanchor"], &["web", "--reanchor"]] {
        folder.scan_in(&folder.root, args);
        assert_eq!(folder.references(), [API, "web/a.ts#1"], "{args:?}");
    }
    fs::write(folder.root.join("web/a.ts"), "let gone = 1;\n").unwrap();
    folder.scan_in(&folder.root, &["--reanchor"]);
    assert_eq!(folder.references(), [API]);
}

#[test]
fn a_scan_from_a_folder_below_or_around_names_the_file_the_same_way() {
    let folder = Folder::new();
    let plain = folder.root.join("plain");
    fs::create_dir(&plain).unwrap();
    for args in [&["../api"][..], &["../api", "--reanchor"], &["--reanchor"]] {
        folder.scan_in(&plain, args);
        assert_eq!(folder.references(), [API], "{args:?}");
    }
    folder.scan_in(folder.root.parent().unwrap(), &["--reanchor"]);
    assert_eq!(folder.references(), [API]);
}

/// Only files in a repository count from the folder.
#[test]
fn a_file_in_no_repository_keeps_its_path() {
    let folder = Folder::new();
    fs::write(folder.root.join("p.ts"), "// TODO: plain\n").unwrap();
    for args in [&[][..], &["--reanchor"]] {
        folder.scan_in(&folder.root, args);
        assert_eq!(folder.references(), [API, "p.ts#1"], "{args:?}");
    }
}

#[test]
fn the_rest_scan_names_the_file_the_same_way() {
    let folder = Folder::new();
    let resolver = lotar::workspace::TasksDirectoryResolver::resolve(folder.root.join(".tasks").to_str(), None).unwrap();
    for paths in [vec![], vec![folder.root.join("api")]] {
        let request = serde_json::from_value(serde_json::json!({ "paths": paths, "reanchor": true })).unwrap();
        let response = lotar::services::scan_service::ScanService::run(&resolver, request).unwrap();
        assert_eq!(response.entries[0].code_reference, API);
        assert_eq!(folder.references(), [API]);
    }
}

/// Inside a repository paths count from its root, as before. The references a
/// scan of the whole folder saved for the other repositories stay.
#[test]
fn a_scan_inside_one_repository_counts_from_its_root() {
    let folder = Folder::new();
    folder.add_repository("web", "let y = 1;\n");
    let web = folder.root.join("web");
    folder.scan_in(&folder.root, &[]);
    for args in [&["--reanchor"][..], &[".", "--reanchor"]] {
        folder.scan_in(&web, args);
        assert_eq!(folder.references(), [API], "{args:?}");
    }
    fs::write(web.join("a.ts"), "// TODO: y\n").unwrap();
    folder.scan_in(&web, &["--reanchor"]);
    assert_eq!(folder.references(), ["a.ts#1", API]);
}

/// DEV-2402: behind a symlink, `..` is the parent of the folder the link
/// names. The folder counts as opened, also when `.tasks` is a symlink itself.
#[cfg(unix)]
#[test]
fn the_tasks_folder_behind_a_symlink_and_dots_counts_from_the_same_folder() {
    use std::os::unix::fs::symlink;
    for linked_tasks in [false, true] {
        for tasks_dir in [".tasks", "../link/../.tasks"] {
            let folder = Folder::new();
            let parent = folder.root.parent().unwrap();
            fs::create_dir(folder.root.join("plain")).unwrap();
            symlink(folder.root.join("plain"), parent.join("link")).unwrap();
            if linked_tasks {
                fs::create_dir_all(parent.join("store/tasks")).unwrap();
                fs::remove_dir(folder.root.join(".tasks")).unwrap();
                symlink(parent.join("store/tasks"), folder.root.join(".tasks")).unwrap();
            }
            let api = folder.root.join("api").display().to_string();
            for args in [&[api.as_str()][..], &[&api, "--reanchor"], &["--reanchor"]] {
                scan(&folder.root, tasks_dir, args);
                assert_eq!(folder.references(), [API], "{tasks_dir} {args:?}, linked tasks: {linked_tasks}");
            }
        }
    }
}
