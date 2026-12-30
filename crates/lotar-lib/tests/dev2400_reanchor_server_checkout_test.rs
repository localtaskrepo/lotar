//! DEV-2400: what a REST scan with `reanchor` removes doesn't depend on the
//! repository the server runs in.

use crate::common::git::init_repo;
use lotar::services::scan_service::ScanService;
use lotar::storage::manager::Storage;
use lotar::workspace::TasksDirectoryResolver;
use std::fs;
use std::path::{Path, PathBuf};

/// Run the REST scan of the tasks in `project` with the server in `server`.
fn reanchor(server: &Path, project: &Path, paths: &[&Path]) {
    std::env::set_current_dir(server).unwrap();
    let resolver = TasksDirectoryResolver::resolve(project.join(".tasks").to_str(), None).unwrap();
    let request = serde_json::from_value(serde_json::json!({ "paths": paths, "reanchor": true })).unwrap();
    let response = ScanService::run(&resolver, request).unwrap();
    assert!(response.warnings.is_empty(), "{response:?}");
}

fn references(project: &Path) -> Vec<String> {
    let found = Storage::new(&project.join(".tasks")).search(&Default::default());
    found.into_iter().flat_map(|(_, task)| task.references).filter_map(|entry| entry.code).collect()
}

/// The repositories `server/` and `project/`, both with the same ticket's
/// comment in `src/a.ts`; the ticket is the project's.
fn checkouts() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let parent = tempfile::tempdir().unwrap();
    let [server, project] = ["server", "project"].map(|name| parent.path().join(name));
    for repo in [&server, &project] {
        fs::create_dir_all(repo.join("src")).unwrap();
        init_repo(repo);
    }
    fs::create_dir(project.join(".tasks")).unwrap();
    fs::write(project.join("src/a.ts"), "// TODO: here\n").unwrap();
    reanchor(&server, &project, &[]);
    assert_eq!(references(&project), ["src/a.ts#1"]);
    fs::copy(project.join("src/a.ts"), server.join("src/a.ts")).unwrap();
    (parent, server, project)
}

#[test]
fn a_dead_anchor_goes_while_the_server_checkout_has_the_comment() {
    for deleted in [false, true] {
        for narrow in [false, true] {
            let (_parent, server, project) = checkouts();
            let source = project.join("src/a.ts");
            if deleted {
                fs::remove_file(&source).unwrap();
            } else {
                fs::write(&source, "let plain = 1;\n").unwrap();
            }
            let src = project.join("src");
            let paths: &[&Path] = if narrow { &[&src] } else { &[] };
            reanchor(&server, &project, paths);
            assert!(references(&project).is_empty(), "file deleted: {deleted}, paths given: {narrow}");
        }
    }
}

#[test]
fn a_dead_anchor_goes_while_the_server_checkout_has_an_unreadable_file() {
    let (_parent, server, project) = checkouts();
    fs::write(project.join("src/a.ts"), "let plain = 1;\n").unwrap();
    fs::write(server.join("src/a.ts"), b"// caf\xe9\n").unwrap();
    reanchor(&server, &project, &[]);
    assert!(references(&project).is_empty());
}

#[test]
fn a_live_anchor_stays_whatever_the_server_checkout_has() {
    let (_parent, server, project) = checkouts();
    fs::write(server.join("src/a.ts"), "let plain = 1;\n").unwrap();
    reanchor(&server, &project, &[]);
    assert_eq!(references(&project), ["src/a.ts#1"]);
}

/// Tasks in no repository: the references of a repository below them count
/// from the folder that holds the tasks (DEV-2399), also when the server runs
/// in that repository.
#[test]
fn a_live_anchor_stays_when_the_tasks_are_in_no_repository() {
    let parent = tempfile::tempdir().unwrap();
    let server = parent.path().join("api/deep");
    fs::create_dir_all(&server).unwrap();
    fs::create_dir(parent.path().join(".tasks")).unwrap();
    init_repo(parent.path().join("api"));
    fs::write(parent.path().join("api/a.ts"), "// TODO: here\n").unwrap();
    for _ in 0..2 {
        reanchor(&server, parent.path(), &[]);
        assert_eq!(references(parent.path()), ["api/a.ts#1"]);
    }
}
