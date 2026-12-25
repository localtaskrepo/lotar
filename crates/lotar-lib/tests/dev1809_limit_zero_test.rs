//! DEV-1809: `--limit 0` on `lotar stats` and on a task's history is refused,
//! not answered as "nothing found".

use crate::common::cli::{Run, silent_in};
use crate::common::git::{git_with, init_repo};
use clap::CommandFactory;
use std::path::Path;

/// Two tickets with a tag each, not committed.
fn workspace(root: &Path) {
    let project = root.join(".tasks/TEST");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(root.join(".tasks/config.yml"), "default:\n  project: TEST\n").unwrap();
    for (number, tag) in [(1, "red"), (2, "blue")] {
        std::fs::write(project.join(format!("{number}.yml")), format!("title: T{number}\nstatus: Todo\ntags: [{tag}]\n")).unwrap();
    }
}

/// Every `lotar stats` command that has `--limit`, with the arguments it needs.
fn stats_commands() -> Vec<Vec<String>> {
    let cli = lotar::cli::Cli::command();
    let stats = cli.find_subcommand("stats").unwrap();
    stats
        .get_subcommands()
        .filter(|command| command.get_arguments().any(|arg| arg.get_long() == Some("limit")))
        .map(|command| {
            let mut args = vec!["stats".to_string(), command.get_name().to_string()];
            match command.get_name() {
                "distribution" => args.extend(["--field".to_string(), "status".to_string()]),
                "custom-field" => args.extend(["--field".to_string(), "product".to_string()]),
                _ => {}
            }
            args
        })
        .collect()
}

fn assert_refused(root: &Path, command: &[&str], limit: &[&str]) {
    for format in ["text", "json"] {
        let args = [&["--format", format], command, limit].concat();
        let out = silent_in(root).output_of(&args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "lotar {args:?} printed {}{stderr}", String::from_utf8_lossy(&out.stdout));
        assert!(stderr.contains("--limit"), "lotar {args:?} doesn't name --limit: {stderr}");
        assert!(out.stdout.is_empty(), "lotar {args:?} also answered: {}", String::from_utf8_lossy(&out.stdout));
    }
}

#[test]
fn every_stats_command_refuses_limit_zero() {
    let temp = crate::common::temp_dir();
    workspace(temp.path());
    let commands = stats_commands();
    assert!(commands.len() >= 14, "{commands:?}");
    for command in &commands {
        let command: Vec<&str> = command.iter().map(String::as_str).collect();
        assert_refused(temp.path(), &command, &["--limit", "0"]);
    }
    assert_refused(temp.path(), &["stats", "tags"], &["--top", "0"]);
}

#[test]
fn task_history_commands_refuse_limit_zero() {
    let temp = crate::common::temp_dir();
    workspace(temp.path());
    let commands: [&[&str]; 3] = [&["task", "history", "1"], &["task", "history-by-field", "status", "1"], &["task", "history-field", "status", "1"]];
    for command in commands {
        assert_refused(temp.path(), command, &["--limit", "0"]);
        assert_refused(temp.path(), command, &["-L", "0"]);
    }
}

#[test]
fn stats_limit_one_the_default_and_no_data_answer_as_before() {
    let temp = crate::common::temp_dir();
    workspace(temp.path());
    let count = |args: &[&str]| silent_in(temp.path()).json_ok(&[&["--format", "json", "stats"], args].concat())["items"].as_array().unwrap().len();
    assert_eq!(count(&["tags", "--limit", "1"]), 1);
    assert_eq!(count(&["tags"]), 2);
    assert_eq!(count(&["tags", "--filter", "status:Done"]), 0);
    let text = silent_in(temp.path()).text_ok(&["stats", "tags", "--filter", "status:Done"]);
    assert!(text.contains("No tags found."), "{text}");
}

/// Tests that need a real Git repository (see `common::require_git`).
mod git_required {
    use super::*;

    #[test]
    fn history_limit_one_the_default_and_no_data_answer_as_before() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let root = temp.path();
        init_repo(&temp);
        workspace(root);
        git_with(root, &["add", ".tasks/TEST/1.yml"], &[]);
        git_with(root, &["commit", "-m", "add"], &[]);
        std::fs::write(root.join(".tasks/TEST/1.yml"), "title: T1\nstatus: Done\n").unwrap();
        git_with(root, &["commit", "-am", "finish"], &[]);

        let count = |args: &[&str]| silent_in(root).json_ok(&[&["--format", "json", "task", "history"], args].concat())["items"].as_array().unwrap().len();
        assert_eq!(count(&["1", "--limit", "1"]), 1);
        assert_eq!(count(&["1"]), 2);
        assert_eq!(count(&["2"]), 0);
        let text = silent_in(root).text_ok(&["task", "history", "2"]);
        assert!(text.contains("No history for this task."), "{text}");
    }
}
