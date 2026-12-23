//! DEV-1668: a bare ticket number names the same ticket in every command: with `--project` that project's only, else
//! the default project's, else the only ticket with that number.

use crate::common::cli::{Run, lotar_in, queue_lotar};
use crate::common::git::{git, init_repo};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const CONFIG: &str = "default:\n  project: AAA\nagents:\n  quick:\n    runner: command\n    command: \"true\"\n";

fn write_ticket(tasks: &Path, project: &str, number: u32) {
    let dir = tasks.join(project);
    std::fs::create_dir_all(&dir).unwrap();
    let text = format!(
        "title: {project} number {number}\nstatus: Todo\npriority: Medium\ntype: Feature\nassignee: someone\ndue_date: 2027-01-01\n\
         created: 2026-12-02T10:00:00Z\nmodified: 2026-12-02T10:00:00Z\n"
    );
    std::fs::write(dir.join(format!("{number}.yml")), text).unwrap();
}

/// A repository with the default project AAA. Number 1 is in AAA and BBB, 3 only in BBB, 4 in BBB and CCC.
fn workspace() -> TempDir {
    let temp = tempfile::tempdir().unwrap();
    let tasks = temp.path().join(".tasks");
    for (project, number) in [("AAA", 1), ("BBB", 1), ("BBB", 3), ("BBB", 4), ("CCC", 4)] {
        write_ticket(&tasks, project, number);
    }
    std::fs::write(tasks.join("config.yml"), CONFIG).unwrap();
    std::fs::create_dir_all(tasks.join("@sprints")).unwrap();
    std::fs::write(tasks.join("@sprints/1.yml"), "plan:\n  label: First\ncreated: 2026-12-02T10:00:00Z\n").unwrap();
    init_repo(temp.path());
    git(temp.path(), &["add", "."]);
    git(temp.path(), &["commit", "-q", "-m", "tickets"]);
    temp
}

fn files(dir: &Path) -> BTreeMap<PathBuf, String> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files(&path));
        } else if path.extension().is_some_and(|ext| ext == "yml") {
            found.insert(path.clone(), std::fs::read_to_string(&path).unwrap());
        }
    }
    found
}

fn sprint(root: &Path) -> String {
    std::fs::read_to_string(root.join(".tasks/@sprints/1.yml")).unwrap()
}

/// Every command that takes a ticket, with `N` for its number.
const COMMANDS: &[&[&str]] = &[
    &["show", "N"],
    &["status", "N"],
    &["status", "N", "Done"],
    &["priority", "N", "High"],
    &["effort", "N", "2h"],
    &["due-date", "N", "2027-02-02"],
    &["due-date", "N", "--clear"],
    &["assignee", "N", "other"],
    &["assignee", "N", "--clear"],
    &["comment", "N", "hello"],
    &["edit", "N", "--title", "New"],
    &["task", "delete", "N", "--force"],
    &["task", "relationships", "N"],
    &["task", "relationships", "add", "N", "AAA-1", "--kind", "related"],
    &["task", "relationships", "add", "AAA-1", "N", "--kind", "related"],
    &["task", "relationships", "add", "AAA-1", "N", "BBB-1", "--kind", "related"],
    &["task", "reference", "add", "link", "N", "https://example.com"],
    &["task", "archive", "N"],
    &["task", "unarchive", "N"],
    &["task", "timeline", "N"],
    &["task", "history", "N"],
    &["task", "history-by-field", "status", "N"],
    &["task", "diff", "N"],
    &["task", "at", "N", "HEAD"],
    &["task", "move", "N", "--to", "AAA"],
    &["stats", "status", "N", "--time-in-status"],
    &["sprint", "add", "--sprint", "1", "N"],
    &["sprint", "move", "--sprint", "1", "N"],
    &["sprint", "remove", "--sprint", "1", "N"],
    &["agent", "run", "N", "go", "--agent", "quick"],
    &["agent", "list-jobs", "--ticket", "N"],
    &["add", "Linked", "--depends-on", "N"],
];

/// Run `command` for ticket `number`, after `flags`.
fn run(root: &Path, flags: &[&str], command: &[&str], number: &str) -> (bool, String) {
    let args: Vec<&str> = flags.iter().copied().chain(command.iter().map(|arg| if *arg == "N" { number } else { arg })).collect();
    let queue = root.join("queue");
    let mut cmd = queue_lotar(root, &queue);
    cmd.env("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    cmd.text(&args)
}

#[test]
fn a_number_only_one_ticket_has_names_it_in_every_command() {
    for command in COMMANDS {
        let temp = workspace();
        let (ok, text) = run(temp.path(), &[], command, "3");
        assert!(ok, "{command:?}: {text}");
        assert!(!text.contains("AAA-3"), "{command:?}: {text}");
    }
}

#[test]
fn a_number_of_several_other_projects_fails_with_their_ids_and_changes_nothing() {
    let temp = workspace();
    let before = files(&temp.path().join(".tasks"));
    for command in COMMANDS {
        let (ok, text) = run(temp.path(), &[], command, "4");
        assert!(!ok, "{command:?}: {text}");
        assert!(text.contains("BBB-4") && text.contains("CCC-4"), "{command:?}: {text}");
    }
    assert_eq!(files(&temp.path().join(".tasks")), before);
}

#[test]
fn with_project_a_number_never_names_another_projects_ticket() {
    let temp = workspace();
    let before = files(&temp.path().join(".tasks"));
    for command in COMMANDS {
        let (ok, text) = run(temp.path(), &["-p", "AAA"], command, "3");
        assert!(!ok, "{command:?}: {text}");
        assert!(text.contains("AAA-3") && !text.contains("BBB-3"), "{command:?}: {text}");
    }
    assert_eq!(files(&temp.path().join(".tasks")), before);
}

#[test]
fn clear_finds_the_only_ticket_with_the_number() {
    let temp = workspace();
    lotar_in(temp.path()).succeeds(&["due-date", "3", "--clear"]);
    lotar_in(temp.path()).succeeds(&["assignee", "3", "--clear"]);
    let text = std::fs::read_to_string(temp.path().join(".tasks/BBB/3.yml")).unwrap();
    assert!(!text.contains("due_date:") && !text.contains("assignee: someone"), "{text}");
}

#[test]
fn sprint_add_takes_the_default_or_named_projects_ticket() {
    let temp = workspace();
    lotar_in(temp.path()).succeeds(&["sprint", "add", "--sprint", "1", "1"]);
    assert!(sprint(temp.path()).contains("AAA-1") && !sprint(temp.path()).contains("BBB-1"));
    lotar_in(temp.path()).succeeds(&["-p", "BBB", "sprint", "add", "--sprint", "1", "1"]);
    assert!(sprint(temp.path()).contains("BBB-1"));
    lotar_in(temp.path()).succeeds(&["-p", "BBB", "sprint", "remove", "--sprint", "1", "1"]);
    assert!(sprint(temp.path()).contains("AAA-1") && !sprint(temp.path()).contains("BBB-1"));
    // The first number is the sprint when it exists (DEV-1221).
    lotar_in(temp.path()).succeeds(&["sprint", "add", "1", "3"]);
    assert!(sprint(temp.path()).contains("BBB-3"), "{}", sprint(temp.path()));
}

#[test]
fn release_add_takes_the_default_or_named_projects_ticket() {
    let temp = workspace();
    lotar_in(temp.path()).succeeds(&["release", "create", "1.0"]);
    lotar_in(temp.path()).succeeds(&["release", "add", "1.0", "1"]);
    lotar_in(temp.path()).succeeds(&["-p", "BBB", "release", "add", "1.0", "4"]);
    let (ok, text) = lotar_in(temp.path()).text(&["release", "add", "1.0", "4"]);
    assert!(!ok && text.contains("BBB-4") && text.contains("CCC-4"), "{text}");
    let shown = lotar_in(temp.path()).stdout_ok(&["release", "show", "1.0"]);
    assert!(shown.contains("AAA-1") && shown.contains("BBB-4") && !shown.contains("BBB-1"), "{shown}");
}

#[test]
fn a_moved_tickets_number_names_what_it_became() {
    let temp = workspace();
    lotar_in(temp.path()).succeeds(&["task", "move", "BBB-3", "--to", "CCC"]);
    assert!(lotar_in(temp.path()).stdout_ok(&["show", "3"]).contains("CCC-5"));
    assert!(lotar_in(temp.path()).stdout_ok(&["-p", "BBB", "show", "3"]).contains("CCC-5"));
    assert!(lotar_in(temp.path()).stdout_ok(&["show", "BBB-3"]).contains("CCC-5"));
}

#[test]
fn a_link_target_is_first_looked_up_in_the_tickets_own_project() {
    let temp = workspace();
    lotar_in(temp.path()).succeeds(&["task", "relationships", "add", "BBB-1", "4", "--kind", "related"]);
    let text = std::fs::read_to_string(temp.path().join(".tasks/BBB/1.yml")).unwrap();
    assert!(text.contains("BBB-4"), "{text}");
}

#[test]
fn stats_name_the_project_of_the_ticket_they_found() {
    let temp = workspace();
    let stats = lotar_in(temp.path()).json_ok(&["--format", "json", "stats", "status", "3", "--time-in-status"]);
    assert_eq!(stats["project"], "BBB", "{stats}");
}
