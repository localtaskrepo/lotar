//! DEV-1460: in a folder a hub serves, `lotar release` and `lotar sprint`
//! writes go through the hub to that folder's records, as they did before the hub; a
//! release change with another folder's ticket is still refused.
#![cfg(unix)]

use super::dev1425_unscoped_repair_through_hub_test::{NOTE, lotar, serve};
use crate::common::cli::Run;
use std::path::Path;

/// Run `lotar --verbose args` in `dir`; it must go through the hub.
fn through_hub(dir: &Path, queue: &Path, args: &[&str]) -> (bool, String) {
    let (ok, text) = lotar(dir, queue).arg("--verbose").text(args);
    assert!(text.contains(NOTE), "{args:?} went through the hub: {text}");
    (ok, text)
}

#[test]
fn a_served_folders_release_and_sprint_writes_go_to_its_own_records() {
    let temp = tempfile::tempdir().unwrap();
    let (hub, app, queue) = (temp.path().join("hub"), temp.path().join("app"), temp.path().join("queue"));
    std::fs::create_dir_all(hub.join(".tasks")).unwrap();
    std::fs::create_dir_all(app.join(".tasks")).unwrap();
    std::fs::write(hub.join(".tasks/config.yml"), "default:\n  project: HUB\nserver:\n  serve: [app]\nrepos:\n  app: ../app\n").unwrap();
    std::fs::write(app.join(".tasks/config.yml"), "default:\n  project: APP\n").unwrap();
    assert!(lotar(&hub, &queue).args(["add", "hub one"]).status().unwrap().success());
    assert!(lotar(&app, &queue).args(["add", "app one"]).status().unwrap().success());
    let _server = serve(&hub, &queue);

    let (created, text) = through_hub(&app, &queue, &["release", "create", "1.0.0"]);
    assert!(created, "{text}");
    let (added, text) = through_hub(&app, &queue, &["release", "add", "1.0.0", "APP-1"]);
    assert!(added, "{text}");
    assert!(app.join(".tasks/@releases").is_dir(), "the release record is the served folder's");
    assert!(!hub.join(".tasks/@releases").exists(), "nothing written in the hub's release records");
    let ticket = std::fs::read_to_string(app.join(".tasks/APP/1.yml")).unwrap();
    assert!(ticket.contains("releases:"), "APP-1 is in the release: {ticket}");

    let (mixed, text) = through_hub(&app, &queue, &["release", "add", "1.0.0", "APP-1", "HUB-1"]);
    assert!(!mixed && text.contains("spans served folders"), "tickets of two folders are refused: {text}");
    let (foreign, text) = through_hub(&app, &queue, &["release", "add", "1.0.0", "HUB-1"]);
    assert!(!foreign && text.contains("spans served folders"), "the hub's ticket is refused in the served folder's release: {text}");
    assert!(!std::fs::read_to_string(hub.join(".tasks/HUB/1.yml")).unwrap().contains("releases:"));

    let (sprint, text) = through_hub(&app, &queue, &["sprint", "create", "--label", "One"]);
    assert!(sprint, "{text}");
    assert!(app.join(".tasks/@sprints/1.yml").is_file(), "the sprint is the served folder's: {text}");
    assert!(!hub.join(".tasks/@sprints/1.yml").exists(), "nothing written in the hub's sprints");

    let (own, text) = through_hub(&hub, &queue, &["release", "create", "2.0.0"]);
    assert!(own, "{text}");
    assert!(hub.join(".tasks/@releases").is_dir(), "the hub's own release stays the hub's");
}
