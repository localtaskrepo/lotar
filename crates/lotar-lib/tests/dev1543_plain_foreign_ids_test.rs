//! DEV-1543: a plain ID of another repo's ticket (`HUB-1`) is stored as
//! `repo:ID` also through a hub that serves both repos, and by `lotar add`.
#![cfg(unix)]

use super::dev1425_unscoped_repair_through_hub_test::{NOTE, lotar, serve};
use crate::common::cli::Run;
use std::path::{Path, PathBuf};

/// `hub` (HUB) serves `app` (APP) and `lib` (LIB). DUP is a project of the
/// registered repos `one` and `two`; `app` has its own OPS, as `one` has.
struct Repos {
    _temp: tempfile::TempDir,
    hub: PathBuf,
    app: PathBuf,
    lib: PathBuf,
    queue: PathBuf,
}

fn repos() -> Repos {
    let temp = tempfile::tempdir().unwrap();
    let dir = |name: &str| temp.path().join(name);
    let repos = Repos { hub: dir("hub"), app: dir("app"), lib: dir("lib"), queue: dir("queue"), _temp: temp };
    let hub_config = "default:\n  project: HUB\nserver:\n  serve: [app, lib]\nrepos:\n  app: ../app\n  lib: ../lib\n  one: ../one\n  two: ../two\n";
    // `app` names the repos itself, for the runs without a server.
    let app_config = "default:\n  project: APP\nrepos:\n  lib: ../lib\n  one: ../one\n  two: ../two\n";
    for (name, config, projects) in [
        ("hub", hub_config, &["HUB"][..]),
        ("app", app_config, &["APP", "OPS"]),
        ("lib", "default:\n  project: LIB\n", &["LIB"]),
        ("one", "default:\n  project: DUP\n", &["DUP", "OPS", "NEW"]),
        ("two", "default:\n  project: DUP\n", &["DUP"]),
    ] {
        let tasks = repos._temp.path().join(name).join(".tasks");
        std::fs::create_dir_all(&tasks).unwrap();
        std::fs::write(tasks.join("config.yml"), config).unwrap();
        for project in projects {
            std::fs::create_dir_all(tasks.join(project)).unwrap();
            std::fs::write(
                tasks.join(project).join("1.yml"),
                format!("title: {name} {project}\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-12-01T00:00:00Z\n"),
            )
            .unwrap();
        }
    }
    repos
}

fn read(dir: &Path, task: &str) -> String {
    std::fs::read_to_string(dir.join(".tasks").join(task)).unwrap()
}

/// Every ticket file under the repos, with its content.
fn tickets(repos: &Repos) -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    for repo in ["hub", "app", "lib", "one", "two"] {
        for project in std::fs::read_dir(repos._temp.path().join(repo).join(".tasks")).unwrap().flatten().filter(|entry| entry.path().is_dir()) {
            for file in std::fs::read_dir(project.path()).unwrap().flatten().map(|entry| entry.path()) {
                if file.extension().is_some_and(|ext| ext == "yml") {
                    files.push((file.clone(), std::fs::read_to_string(&file).unwrap()));
                }
            }
        }
    }
    files.sort();
    files
}

/// Run `lotar --verbose args` in `dir`; `hub` says whether it goes through one.
fn run(repos: &Repos, dir: &Path, hub: bool, args: &[&str]) -> (bool, String) {
    let (ok, text) = lotar(dir, &repos.queue).arg("--verbose").text(args);
    assert!(!hub || text.contains(NOTE), "{args:?} went through the hub: {text}");
    (ok, text)
}

#[test]
fn a_hub_stores_a_plain_id_of_another_served_folder_on_the_focused_ticket_only() {
    let repos = repos();
    let _server = serve(&repos.hub, &repos.queue);
    let link =
        |operation: &str, target: &str, kind: &str| run(&repos, &repos.app, true, &["task", "relationships", operation, "APP-1", target, "--kind", kind]);
    let lib = read(&repos.lib, "LIB/1.yml");

    let (ok, text) = link("add", "LIB-1", "depends-on");
    assert!(ok, "{text}");
    assert!(read(&repos.app, "APP/1.yml").contains("- lib:LIB-1"), "{}", read(&repos.app, "APP/1.yml"));
    assert_eq!(read(&repos.lib, "LIB/1.yml"), lib);
    let (ok, text) = link("remove", "LIB-1", "depends-on");
    assert!(ok, "{text}");
    assert!(!read(&repos.app, "APP/1.yml").contains("- lib:LIB-1"));
    assert_eq!(read(&repos.lib, "LIB/1.yml"), lib);

    let before = tickets(&repos);
    // A kind that can't name another repo, a project in two registered repos,
    // and the server's own folder, which `repos` doesn't name.
    for (target, kind, error) in [
        ("LIB-1", "blocks", "can only be in depends_on, related, parent or children"),
        ("DUP-1", "related", "'DUP-1' is missing; name a ticket in another repo as <repo>:<ID>"),
        ("HUB-1", "related", "'HUB-1' is missing; name a ticket in another repo as <repo>:<ID>"),
    ] {
        let (ok, text) = link("add", target, kind);
        assert!(!ok && text.contains(error), "{target} {kind}: {text}");
    }
    assert_eq!(tickets(&repos), before);

    // OPS is in this folder and in `one`: this folder's ticket wins.
    let (ok, text) = link("add", "OPS-1", "related");
    assert!(ok, "{text}");
    assert!(read(&repos.app, "APP/1.yml").contains("- OPS-1") && read(&repos.app, "OPS/1.yml").contains("- APP-1"));
}

/// DEV-1597: several links in one call, one of them refused first.
fn several_links(hub: bool) {
    let repos = repos();
    let _server = hub.then(|| serve(&repos.hub, &repos.queue));
    let link = |args: &[&str]| run(&repos, &repos.app, hub, &[&["task", "relationships", "add", "APP-1"][..], args].concat());

    let before = tickets(&repos);
    let (ok, text) = link(&["--related", "OPS-1", "--blocks", "LIB-1", "--related", "DUP-1", "--depends-on", "lib:LIB-9", "--fixes", "OPS-9"]);
    assert!(!ok, "{text}");
    for line in [
        "refused 4 of 5",
        "- blocks lib:LIB-1: a task in another repo can only be in",
        "- related DUP-1: Relationship task 'DUP-1' is missing",
        "- depends_on lib:LIB-9: cross-repo task is unresolved",
        "- fixes OPS-9: Relationship task 'OPS-9' is missing",
    ] {
        assert!(text.contains(line), "{line}: {text}");
    }
    assert_eq!(tickets(&repos), before);

    let args = ["--related", "OPS-1", "--depends-on", "LIB-1", "--depends-on", "lib:LIB-1", "--parent", "lib:LIB-1"];
    for outcome in ["added", "exists already"] {
        let (ok, text) = link(&args);
        assert!(ok, "{text}");
        for line in ["APP-1 related OPS-1", "APP-1 depends-on lib:LIB-1", "APP-1 parent lib:LIB-1"] {
            assert_eq!(text.matches(&format!("{line}: {outcome}")).count(), 1, "{line}: {text}");
        }
    }
    let task = read(&repos.app, "APP/1.yml");
    assert!(task.contains("- lib:LIB-1") && task.contains("parent: lib:LIB-1") && task.contains("- OPS-1"), "{task}");
    assert!(read(&repos.app, "OPS/1.yml").contains("- APP-1"));
    assert!(!read(&repos.lib, "LIB/1.yml").contains("relationships"));

    // A parent in another repo counts as one, also for the new child's side.
    let before = tickets(&repos);
    let (ok, text) = link(&["--parent", "OPS-1", "--related", "OPS-1"]);
    assert!(!ok && text.contains("- parent OPS-1: APP-1 already has parent lib:LIB-1 in another repo; remove it first"), "{text}");
    let (ok, text) = run(&repos, &repos.app, hub, &["task", "relationships", "add", "OPS-1", "APP-1", "LIB-1", "--kind", "children"]);
    assert!(!ok && text.contains("- children APP-1: APP-1 already has parent lib:LIB-1 in another repo; remove it first"), "{text}");
    assert_eq!(tickets(&repos), before);
}

#[test]
fn several_links_without_a_server() {
    several_links(false);
}

#[test]
fn several_links_through_a_hub() {
    several_links(true);
}

fn add_takes_plain_ids(hub: bool) {
    let repos = repos();
    let _server = hub.then(|| serve(&repos.hub, &repos.queue));
    let add = |args: &[&str]| run(&repos, &repos.app, hub, args);

    // The same ticket in both forms is one link.
    let (ok, text) = add(&["add", "First", "--depends-on", "LIB-1", "--depends-on", "lib:LIB-1", "--related", "LIB-1", "--related", "OPS-1"]);
    assert!(ok, "{text}");
    let first = read(&repos.app, "APP/2.yml");
    assert_eq!((first.matches("- lib:LIB-1").count(), first.matches("- OPS-1").count()), (2, 1), "{first}");
    assert!(read(&repos.app, "OPS/1.yml").contains("- APP-2"), "the local OPS-1 wins over the one in `one`");
    assert!(!read(&repos.lib, "LIB/1.yml").contains("relationships"));
    let (ok, text) = add(&["task", "add", "Second", "--related", "LIB-1"]);
    assert!(ok, "{text}");
    assert!(read(&repos.app, "APP/3.yml").contains("- lib:LIB-1"));

    let before = tickets(&repos);
    for (args, error) in [
        (&["--blocks", "LIB-1"][..], "can only be in depends_on, related, parent or children"),
        (&["--related", "DUP-1"], "Relationship task 'DUP-1' is missing"),
        (&["--depends-on", "NONE-1"], "Relationship task 'NONE-1' is missing"),
        (&["--depends-on", "LIB-9"], "lib:LIB-9 does not exist"),
    ] {
        let (ok, text) = add(&[&["add", "Refused"][..], args].concat());
        assert!(!ok && text.contains(error), "{args:?}: {text}");
    }
    assert_eq!(tickets(&repos), before);
}

#[test]
fn add_stores_a_plain_id_of_another_repo_without_a_server() {
    add_takes_plain_ids(false);
}

#[test]
fn add_stores_a_plain_id_of_another_repo_through_a_hub() {
    add_takes_plain_ids(true);
}

#[test]
fn an_add_preview_names_the_other_repo() {
    let repos = repos();
    let before = tickets(&repos);
    let preview = |args: &[&str]| run(&repos, &repos.app, false, &[&["add", "Preview", "--dry-run"][..], args].concat());
    let (ok, text) = preview(&["--depends-on", "LIB-1"]);
    assert!(ok && text.contains("depends-on: lib:LIB-1"), "{text}");
    let (ok, text) = preview(&["--fixes", "LIB-1"]);
    assert!(!ok && text.contains("can only be in depends_on, related, parent or children"), "{text}");
    assert_eq!(tickets(&repos), before);
}

/// `one` has a NEW, but the NEW this ticket starts here, the folder's first project, wins.
#[test]
fn a_plain_id_of_the_project_the_ticket_starts_is_local() {
    let repos = repos();
    for project in ["APP", "OPS"] {
        std::fs::remove_dir_all(repos.app.join(".tasks").join(project)).unwrap();
    }
    let before = tickets(&repos);
    let (ok, text) = run(&repos, &repos.app, false, &["add", "Refused", "--project", "NEW", "--related", "NEW-2"]);
    assert!(!ok && text.contains("Relationship task 'NEW-2' is missing"), "{text}");
    assert_eq!(tickets(&repos), before);
}
