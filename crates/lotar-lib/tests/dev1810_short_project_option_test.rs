//! DEV-1810: `-p` after a command is `--project`, also where the command
//! declares its own `--project`. `serve` is the exception: `-p` is its port.

use crate::common::cli::{Run, silent_in};
use clap::Command;

/// Commands with a `--project` of their own, with arguments that print a result.
const COMMANDS: [&[&str]; 7] = [
    &["config", "show"],
    &["config", "validate"],
    &["config", "normalize"],
    &["config", "init", "--dry-run", "--yes"],
    &["init", "--dry-run", "--yes"],
    &["sprint", "backlog"],
    &["release", "backlog"],
];

fn check_short_project(command: &Command, path: &str, seen: &mut Vec<String>, wrong: &mut Vec<String>) {
    for sub in command.get_subcommands().filter(|sub| sub.get_name() != "help") {
        let path = format!("{path} {}", sub.get_name());
        if path != " serve" && !sub.get_arguments().any(|arg| arg.get_long() == Some("project") && arg.get_short() == Some('p')) {
            wrong.push(path.clone());
        }
        check_short_project(sub, &path, seen, wrong);
        seen.push(path);
    }
}

#[test]
fn every_command_with_project_takes_the_short_form() {
    let mut cli = lotar::cli::base_command();
    // Passes the global options on to each command.
    cli.build();
    let (mut seen, mut wrong) = (Vec::new(), Vec::new());
    check_short_project(&cli, "", &mut seen, &mut wrong);
    assert!(seen.iter().any(|path| path == " config show"), "{seen:?}");
    assert!(wrong.is_empty(), "`-p` is not `--project` after:\n{}\nadd `short = 'p'` to its own `project` argument", wrong.join("\n"));
}

#[test]
fn the_short_form_gives_the_same_result_as_the_long_one() {
    let dir = tempfile::tempdir().unwrap();
    for project in ["AUTH", "BACK"] {
        std::fs::create_dir_all(dir.path().join(".tasks").join(project)).unwrap();
        silent_in(dir.path()).succeeds(&["add", &format!("Ticket of {project}"), "--project", project]);
        silent_in(dir.path()).succeeds(&["config", "set", "default.priority", "High", "--project", project]);
    }
    for command in COMMANDS {
        // A new project's name for `init`, an existing prefix for the others.
        let project = if command.contains(&"init") { "Mobile App" } else { "AUTH" };
        let run = |args: &[&str]| silent_in(dir.path()).text_ok(args);
        let long = run(&[command, &["--project", project]].concat());
        assert_ne!(long, run(command), "{command:?}: the project makes no difference");
        assert_eq!(run(&[command, &["-p", project]].concat()), long, "{command:?} -p");
        assert_eq!(run(&[command, &[&format!("-p{project}")]].concat()), long, "{command:?} -p<value>");
        assert_eq!(run(&[&["-p", project], command].concat()), long, "-p {command:?}");
    }
}

#[test]
fn the_help_shows_the_short_form() {
    let dir = tempfile::tempdir().unwrap();
    for command in COMMANDS {
        let words: Vec<&str> = command.iter().copied().filter(|word| !word.starts_with("--")).collect();
        let help = silent_in(dir.path()).stdout_ok(&[&words[..], &["--help"]].concat());
        assert!(help.contains("-p, --project <PROJECT>"), "{words:?}: {help}");
    }
}
