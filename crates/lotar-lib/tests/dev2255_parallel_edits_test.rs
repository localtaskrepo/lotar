//! DEV-2255: `edit --tag`, `--untag` and `--field` started at the same time on
//! one ticket all stay, with and without a running instance.
#![cfg(unix)]

use crate::common::cli::Run;
use crate::dev1030_writes_through_instance_test::{Workspace, lotar, serve, workspace};

const WRITERS: usize = 8;

/// Start one `lotar edit TEST-1` per writer together; each must succeed.
fn edit_together(ws: &Workspace, args: impl Fn(usize) -> Vec<String> + Sync) {
    let start = std::sync::Barrier::new(WRITERS);
    std::thread::scope(|scope| {
        for writer in 0..WRITERS {
            let (args, start) = (&args, &start);
            scope.spawn(move || {
                let args = args(writer);
                let args: Vec<&str> = ["edit", "TEST-1"].into_iter().chain(args.iter().map(String::as_str)).collect();
                start.wait();
                lotar(ws).succeeds(&args);
            });
        }
    });
}

fn ticket(ws: &Workspace) -> serde_yaml_ng::Value {
    serde_yaml_ng::from_str(&std::fs::read_to_string(ws.fixtures.tasks_root.join("TEST/1.yml")).unwrap()).unwrap()
}

fn tags(ws: &Workspace) -> Vec<String> {
    let mut tags: Vec<String> = serde_yaml_ng::from_value(ticket(ws)["tags"].clone()).unwrap_or_default();
    tags.sort();
    tags
}

fn every_change_stays(ws: &Workspace) {
    edit_together(ws, |n| vec!["--tag".into(), format!("old{n}")]);
    assert_eq!(tags(ws), (0..WRITERS).map(|n| format!("old{n}")).collect::<Vec<_>>());

    edit_together(ws, |n| vec!["--field".into(), format!("f{n}=v{n}")]);
    let saved = ticket(ws);
    for n in 0..WRITERS {
        assert_eq!(saved["custom_fields"][format!("f{n}")].as_str(), Some(format!("v{n}").as_str()), "{saved:?}");
    }

    // All three at once: each writer removes its own, adds one and drops one.
    edit_together(ws, |n| vec!["--untag".into(), format!("old{n}"), "--tag".into(), format!("new{n}"), "--field".into(), format!("f{n}=")]);
    assert_eq!(tags(ws), (0..WRITERS).map(|n| format!("new{n}")).collect::<Vec<_>>());
    let saved = ticket(ws);
    assert!((0..WRITERS).all(|n| saved["custom_fields"].get(format!("f{n}")).is_none()), "{saved:?}");
}

fn allow_any_field(ws: &Workspace) {
    std::fs::write(ws.fixtures.tasks_root.join("config.yml"), "default:\n  project: TEST\ncustom:\n  fields: ['*']\n").unwrap();
}

#[test]
fn edits_of_the_files_all_stay() {
    let ws = workspace();
    allow_any_field(&ws);
    every_change_stays(&ws);
}

#[test]
fn edits_through_the_running_instance_all_stay() {
    let ws = workspace();
    allow_any_field(&ws);
    let _server = serve(&ws);
    every_change_stays(&ws);
}
