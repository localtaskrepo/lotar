//! DEV-1425: in a folder a hub serves, an unscoped relationship repair
//! preview's revision applies unscoped. The hub routes a write without a
//! project to its own folder: the CLI names its folder in `?folder=`, the
//! repair's scope still all projects, also in a folder with no project yet.
#![cfg(unix)]

use crate::common;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

pub(crate) fn lotar(dir: &Path, queue: &Path) -> Command {
    let mut cmd = Command::new(common::lotar_bin());
    cmd.current_dir(dir)
        .env_remove("RUST_TEST_THREADS")
        .env_remove("LOTAR_TASKS_DIR")
        .env_remove("LOTAR_WORKSPACE_ROOT")
        .env_remove("LOTAR_INSTANCE_DIR")
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .env("LOTAR_AGENT_QUEUE_DIR", queue)
        .env("LOTAR_AUTOMATION_STATE_DIR", queue.join("state"))
        .env_remove("LOTAR_AGENT_JOB_ID")
        .env_remove("LOTAR_TICKET_ID")
        .env_remove("LOTAR_AUTOMATION_EVENT")
        .env("LOTAR_DEFAULT_REPORTER", "tester")
        .env("LOTAR_TEST_SILENT", "1");
    cmd
}

/// A running `lotar serve`, stopped on drop.
pub(crate) struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(crate) fn serve(hub: &Path, queue: &Path) -> Server {
    let mut child = lotar(hub, queue).args(["serve", "--port", "0"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.contains("URL: http://") {
                let _ = tx.send(());
            }
        }
    });
    let server = Server(child);
    rx.recv_timeout(Duration::from_secs(60)).expect("lotar serve did not start");
    server
}

pub(crate) const NOTE: &str = "Writing through the running instance at";

/// An unscoped repair preview in `dir`: its revision and the tasks it changes.
fn preview(dir: &Path, queue: &Path) -> (String, Vec<String>) {
    let out = lotar(dir, queue).args(["--format", "json", "task", "relationships", "repair"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let changed = json["changed_tasks"].as_array().unwrap().iter().map(|id| id.as_str().unwrap().to_string()).collect();
    (json["revision"].as_str().expect("a revision").to_string(), changed)
}

/// `source` depends on `target`, with `target`'s `blocks` mirror dropped
/// from its file, so a repair adds it back.
fn broken_link(dir: &Path, queue: &Path, source: &str, target: &str) {
    let out = lotar(dir, queue).args(["task", "relationships", "add", source, target, "--kind", "depends-on"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let (project, number) = target.split_once('-').unwrap();
    let path = dir.join(format!(".tasks/{project}/{number}.yml"));
    let mut task: serde_yaml_ng::Value = serde_yaml_ng::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    task["relationships"].as_mapping_mut().unwrap().remove("blocks");
    std::fs::write(&path, serde_yaml_ng::to_string(&task).unwrap()).unwrap();
}

fn blocks(dir: &Path, id: &str) -> bool {
    let (project, number) = id.split_once('-').unwrap();
    std::fs::read_to_string(dir.join(format!(".tasks/{project}/{number}.yml"))).unwrap().contains("blocks")
}

#[test]
fn an_unscoped_preview_revision_applies_unscoped_through_the_hub_to_the_folder_it_previewed() {
    let temp = tempfile::tempdir().unwrap();
    let (hub, app, empty, queue) = (temp.path().join("hub"), temp.path().join("app"), temp.path().join("empty"), temp.path().join("queue"));
    std::fs::create_dir_all(hub.join(".tasks")).unwrap();
    std::fs::create_dir_all(app.join(".tasks")).unwrap();
    // Initialized, no project yet: nothing in it names its folder but the folder.
    std::fs::create_dir_all(empty.join(".tasks")).unwrap();
    std::fs::write(empty.join(".tasks/config.yml"), "default:\n  project: NEW\n").unwrap();
    std::fs::write(hub.join(".tasks/config.yml"), "default:\n  project: HUB\nserver:\n  serve: [app, empty]\nrepos:\n  app: ../app\n  empty: ../empty\n")
        .unwrap();
    std::fs::write(app.join(".tasks/config.yml"), "default:\n  project: APP\n").unwrap();
    for title in ["hub one", "hub two"] {
        assert!(lotar(&hub, &queue).args(["add", title]).status().unwrap().success());
    }
    for project in ["APP", "OPS"] {
        std::fs::create_dir_all(app.join(".tasks").join(project)).unwrap();
    }
    for (title, project) in [("first", "APP"), ("second", "APP"), ("third", "OPS"), ("fourth", "OPS")] {
        assert!(lotar(&app, &queue).args(["add", title, "--project", project]).status().unwrap().success());
    }
    broken_link(&app, &queue, "APP-1", "APP-2");
    broken_link(&app, &queue, "OPS-1", "OPS-2");
    broken_link(&hub, &queue, "HUB-1", "HUB-2");
    let _server = serve(&hub, &queue);

    for (dir, targets) in [(&app, &["APP-2", "OPS-2"][..]), (&empty, &[][..]), (&hub, &["HUB-2"][..])] {
        let (revision, changed) = preview(dir, &queue);
        assert_eq!(changed, targets, "{}: the preview repairs every project of its folder", dir.display());
        let out = lotar(dir, &queue).args(["--verbose", "task", "relationships", "repair", "--apply", "--expected-revision", &revision]).output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{}: {}{stderr}", dir.display(), String::from_utf8_lossy(&out.stdout));
        assert!(stderr.contains(NOTE), "{}: applied through the hub: {stderr}", dir.display());
        for id in targets {
            assert!(blocks(dir, id), "{}: {id} got its blocks mirror back", dir.display());
        }
    }
}
