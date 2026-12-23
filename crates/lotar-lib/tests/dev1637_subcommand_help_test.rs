//! DEV-1637: `--help` on a subcommand shows that subcommand's usage,
//! arguments and options, not the whole command's help page.

use crate::common::cli::{Run, lotar_in};
use clap::Command;
use lotar::cli::subcommand_help::{HelpRequest, for_flag, for_help_word, for_topic};

fn words(line: &str) -> Vec<String> {
    line.split_whitespace().map(String::from).collect()
}

fn by_flag(line: &str) -> HelpRequest {
    let words = words(line);
    for_flag(&words[0], &words[1..])
}

fn by_topic(line: &str) -> HelpRequest {
    for_topic(&words(line))
}

fn text_of(request: HelpRequest) -> String {
    match request {
        HelpRequest::Subcommand(text) => text,
        other => panic!("no subcommand help: {other:?}"),
    }
}

/// Every command below `command` with the words that name it, hidden ones too.
fn walk(command: &Command, path: &str, visit: &mut impl FnMut(&str, &Command)) {
    for sub in command.get_subcommands().filter(|sub| sub.get_name() != "help") {
        let path = format!("{path} {}", sub.get_name()).trim_start().to_string();
        visit(&path, sub);
        walk(sub, &path, visit);
    }
}

#[test]
fn every_subcommand_shows_its_own_help_and_an_existing_page() {
    let mut seen = Vec::new();
    walk(&lotar::cli::base_command(), "", &mut |path, _| {
        if !path.contains(' ') {
            return;
        }
        let help = text_of(by_flag(path));
        assert!(help.contains(&format!("Usage: lotar {path}")), "{path}: {help}");
        assert_eq!(text_of(by_topic(path)), help, "lotar help {path}");
        let page = help.lines().last().and_then(|line| line.strip_prefix("Full page: lotar help ")).unwrap_or_else(|| panic!("{path}: {help}"));
        let pages = lotar::help::HelpSystem::new(lotar::output::OutputFormat::Text, false);
        assert!(pages.show_command_help(page).is_ok(), "{path}: no page {page}");
        seen.push(path.to_string());
    });
    for path in ["task edit", "agent queue move", "automation run", "sprint add", "config show", "task relationships add", "task reference add upload"] {
        assert!(seen.iter().any(|known| known == path), "{path} missing: {seen:?}");
    }
}

#[test]
fn everything_shown_has_a_description() {
    let mut missing = Vec::new();
    walk(&lotar::cli::base_command(), "", &mut |path, command| {
        if command.get_about().is_none() {
            missing.push(path.to_string());
        }
        for arg in command.get_arguments().filter(|arg| !arg.is_hide_set() && arg.get_help().is_none()) {
            missing.push(format!("{path}: {}", arg.get_id()));
        }
    });
    assert!(missing.is_empty(), "add a doc comment in cli/args for:\n{}", missing.join("\n"));
}

#[test]
fn hidden_options_stay_hidden() {
    let help = text_of(by_flag("sprint backlog"));
    assert!(help.contains("--cleanup-missing") && !help.contains("--query-term") && !help.contains("--verbose"), "{help}");
}

#[test]
fn shortcuts_without_a_page_show_their_options() {
    for (command, page) in [("edit", "task"), ("update", "task"), ("show", "task"), ("view", "task"), ("init", "config"), ("pull", "sync"), ("push", "sync")] {
        let help = text_of(by_flag(command));
        assert!(help.contains("Usage: lotar ") && help.ends_with(&format!("Full page: lotar help {page}")), "{command}: {help}");
        assert_eq!(by_topic(command), HelpRequest::Page(command.into()), "lotar help {command} is a topic");
    }
}

#[test]
fn commands_with_a_page_and_topics_keep_it() {
    for command in ["add", "list", "ls", "comment", "status", "task", "tasks", "agent", "config", "sprint", "release", "stats", "git"] {
        assert_eq!(by_flag(command), HelpRequest::Page(command.into()));
        assert_eq!(by_topic(command), HelpRequest::Page(command.into()));
    }
    // Words after a command without subcommands are its values.
    assert_eq!(by_flag("add edit"), HelpRequest::Page("add".into()));
    assert_eq!(by_topic("task-model"), HelpRequest::Page("task-model".into()));
    assert_eq!(by_topic(""), HelpRequest::Overview);
    assert_eq!(by_flag("nosuchcmd edit"), HelpRequest::Overview);
}

#[test]
fn options_and_their_values_dont_change_which_help_is_shown() {
    let expected = by_flag("task edit");
    for line in [
        "task -p list edit",
        "task --project list edit",
        "task --project=list edit",
        "task -plist edit",
        "task -v --format json edit",
        "task edit list",
        "task edit --title add",
        "tasks --help edit",
    ] {
        assert_eq!(by_flag(line), expected, "{line}");
    }
    assert_eq!(by_topic("--format json task -p list edit"), expected);
    assert_eq!(by_flag("agent ls"), by_flag("agent list-running"), "aliases");
    assert_eq!(by_flag("task -- edit"), HelpRequest::Page("task".into()));
}

#[test]
fn the_binary_prints_one_subcommand() {
    let dir = tempfile::tempdir().unwrap();
    let help = lotar_in(dir.path()).stdout_ok(&["task", "edit", "--help"]);
    assert!(help.contains("Usage: lotar task edit") && help.contains("--untag") && !help.contains("relationships"), "{help}");
    assert!(help.ends_with("\nFull page: lotar help task\n"), "{help}");
    for args in [
        &["task", "edit", "-h"][..],
        &["help", "task", "edit"],
        &["-p", "X", "task", "edit", "--help"],
        &["task", "edit", "--format", "json", "--help"],
        &["task", "--help", "edit"],
    ] {
        assert_eq!(lotar_in(dir.path()).stdout_ok(args), help, "{args:?}");
    }
    let page = lotar_in(dir.path()).stdout_ok(&["task", "--help"]);
    assert_eq!(lotar_in(dir.path()).stdout_ok(&["help", "task"]), page);
    assert!(page.contains("relationships") && !page.contains("Full page:"), "{page}");
}

#[test]
fn an_unknown_subcommand_lists_the_known_ones_and_fails() {
    let dir = tempfile::tempdir().unwrap();
    for (args, group, known) in [
        (&["agent", "nope", "--help"][..], "lotar agent", "list-jobs"),
        (&["help", "agent", "nope"], "lotar agent", "list-jobs"),
        (&["task", "reference", "nope", "-h"], "lotar task reference", "remove"),
    ] {
        let out = lotar_in(dir.path()).output_of(args);
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {err}");
        assert!(out.stdout.is_empty(), "{args:?}");
        assert!(err.contains(&format!("Unknown subcommand 'nope' for '{group}'")) && err.contains(known), "{args:?}: {err}");
        assert!(!err.contains("\n  worker") && !err.contains("\n  help"), "{args:?}: {err}");
    }
}

#[test]
fn help_after_the_separator_is_a_value() {
    let dir = tempfile::tempdir().unwrap();
    let out = lotar_in(dir.path()).stdout_ok(&["add", "-p", "SEP", "--", "--help"]);
    assert!(out.contains("Created task"), "{out}");
    assert!(lotar_in(dir.path()).stdout_ok(&["show", "SEP-1"]).contains("--help"));
}

/// DEV-1651: a word that is neither a command nor a page is looked up below `task`.
#[test]
fn a_topic_without_a_page_shows_the_task_subcommand() {
    for topic in ["relationships", "reference", "timeline", "relationships add", "reference add upload", "delete"] {
        let help = text_of(by_topic(topic));
        assert!(help.contains(&format!("Usage: lotar task {topic}")), "{topic}: {help}");
        assert_eq!(help, text_of(by_flag(&format!("task {topic}"))), "{topic}");
    }
    // `history` is a task subcommand too, but has a page.
    assert_eq!(by_topic("history"), HelpRequest::Page("history".into()));
    assert_eq!(by_topic("topics"), HelpRequest::Page("topics".into()));
    assert_eq!(by_topic("nosuchcmd"), HelpRequest::Page("nosuchcmd".into()));
    assert!(matches!(by_topic("reference nope"), HelpRequest::UnknownSubcommand(_)));
}

fn by_help_word(line: &str) -> Option<HelpRequest> {
    let words = words(line);
    for_help_word(&words[0], &words[1..])
}

/// DEV-1651: `lotar task help edit` is `lotar task edit --help`, at every level of every group.
#[test]
fn the_help_word_of_a_group_shows_the_same_as_the_flag() {
    walk(&lotar::cli::base_command(), "", &mut |path, _| {
        let names = words(path);
        for at in 1..names.len() {
            let line = format!("{} help {}", names[..at].join(" "), names[at..].join(" "));
            assert_eq!(by_help_word(&line), Some(by_flag(path)), "lotar {line}");
            assert_eq!(by_flag(&line), by_flag(path), "lotar {line} --help");
        }
    });
    assert_eq!(by_help_word("task reference help"), Some(by_flag("task reference")));
    assert_eq!(by_help_word("task -p help help edit"), Some(by_flag("task edit")));
    assert!(matches!(by_help_word("task help nope"), Some(HelpRequest::UnknownSubcommand(_))));
    // Not a request for one subcommand's help, or not a request at all.
    for line in ["task help", "task edit", "task nope help", "task edit help", "task add help", "add help", "task -- help edit", "nosuchcmd help edit"] {
        assert_eq!(by_help_word(line), None, "{line}");
    }
}

#[test]
fn the_binary_answers_help_words_and_task_topics() {
    let dir = tempfile::tempdir().unwrap();
    for (args, same) in [
        (&["help", "relationships"][..], &["task", "relationships", "--help"][..]),
        (&["help", "reference"], &["task", "reference", "--help"]),
        (&["help", "timeline"], &["task", "timeline", "--help"]),
        (&["task", "help", "edit"], &["task", "edit", "--help"]),
        (&["agent", "help", "queue", "move"], &["agent", "queue", "move", "--help"]),
        (&["-p", "X", "task", "reference", "help", "add"], &["task", "reference", "add", "--help"]),
    ] {
        let help = lotar_in(dir.path()).stdout_ok(args);
        assert!(help.contains("\nFull page: lotar help "), "{args:?}: {help}");
        assert_eq!(help, lotar_in(dir.path()).stdout_ok(same), "{args:?}");
    }
    let out = lotar_in(dir.path()).output_of(&["task", "help", "nope"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains("Unknown subcommand 'nope' for 'lotar task'"), "{err}");
    // A title stays a title.
    let added = lotar_in(dir.path()).stdout_ok(&["task", "add", "-p", "HLP", "help"]);
    assert!(added.contains("Created task"), "{added}");
}
