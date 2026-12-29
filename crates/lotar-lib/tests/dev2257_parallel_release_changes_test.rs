//! DEV-2257: `release add` and `release remove` started at the same time on
//! one ticket all stay, with and without a running instance.
#![cfg(unix)]

use crate::common::cli::Run;
use crate::dev1030_writes_through_instance_test::{Workspace, lotar, serve, workspace};

const WRITERS: usize = 8;

/// Start one `lotar release <args>` per writer together; each must succeed.
fn change_together(ws: &Workspace, args: impl Fn(usize) -> [String; 2] + Sync) {
    let start = std::sync::Barrier::new(WRITERS);
    std::thread::scope(|scope| {
        for writer in 0..WRITERS {
            let (args, start) = (&args, &start);
            scope.spawn(move || {
                let [action, release] = args(writer);
                start.wait();
                lotar(ws).succeeds(&["release", &action, &release, "TEST-1"]);
            });
        }
    });
}

fn releases(ws: &Workspace) -> Vec<usize> {
    let ticket: serde_yaml_ng::Value = serde_yaml_ng::from_str(&std::fs::read_to_string(ws.fixtures.tasks_root.join("TEST/1.yml")).unwrap()).unwrap();
    serde_yaml_ng::from_value(ticket["releases"].clone()).unwrap_or_default()
}

/// Two releases per writer: #1 to #8, then #9 to #16.
fn create_releases(ws: &Workspace) {
    for n in 1..=2 * WRITERS {
        lotar(ws).succeeds(&["release", "create", &format!("1.{n}.0")]);
    }
}

fn every_change_stays(ws: &Workspace) {
    change_together(ws, |n| ["add".into(), format!("1.{}.0", n + 1)]);
    assert_eq!(releases(ws), (1..=WRITERS).collect::<Vec<_>>());

    // Half remove one, half add one.
    change_together(ws, |n| if n % 2 == 0 { ["remove".into(), format!("1.{}.0", n + 1)] } else { ["add".into(), format!("1.{}.0", WRITERS + n + 1)] });
    assert_eq!(releases(ws), [2, 4, 6, 8, 10, 12, 14, 16]);
}

#[test]
fn release_changes_of_the_files_all_stay() {
    let ws = workspace();
    create_releases(&ws);
    every_change_stays(&ws);
}

#[test]
fn release_changes_through_the_running_instance_all_stay() {
    let ws = workspace();
    create_releases(&ws);
    let _server = serve(&ws);
    every_change_stays(&ws);
}
