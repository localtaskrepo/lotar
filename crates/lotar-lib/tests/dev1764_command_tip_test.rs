//! DEV-1764: a command that exists under another name is refused with a tip
//! that names it, instead of Clap's guess from the spelling. DEV-2330: so is
//! `list` or `show` after a command that shows its list by itself.

use crate::common;
use clap::CommandFactory;
use common::TestFixtures;
use common::cli::{Run, lotar_in};

/// What `lotar <args>` prints to stderr; it must fail with exit code 1.
fn refused(args: &[&str]) -> String {
    let fixtures = TestFixtures::new();
    let out = lotar_in(fixtures.get_temp_path()).output_of(args);
    assert_eq!(out.status.code(), Some(1), "{args:?}");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn tips(stderr: &str) -> Vec<&str> {
    stderr.lines().filter_map(|line| line.trim().strip_prefix("tip: ")).collect()
}

#[test]
fn a_task_action_names_its_full_command() {
    let stderr = refused(&["relationships", "T-1"]);
    assert!(stderr.contains("unrecognized subcommand 'relationships'"), "{stderr}");
    assert_eq!(tips(&stderr), ["the command is 'lotar task relationships'"]);
    // Also where Clap guessed other commands, after a global option, and for an alias.
    assert_eq!(tips(&refused(&["-p", "T", "history", "T-1"])), ["the command is 'lotar task history'"]);
    assert_eq!(tips(&refused(&["references", "list", "T-1"])), ["the command is 'lotar task reference'"]);
}

#[test]
fn every_task_action_without_a_short_form_gets_the_tip() {
    let cli = lotar::cli::Cli::command();
    let task = cli.find_subcommand("task").unwrap();
    let mut checked = 0;
    for name in task.get_subcommands().map(clap::Command::get_name).filter(|name| cli.find_subcommand(name).is_none()) {
        let args = ["lotar", name].map(String::from);
        let Err(mut error) = cli.clone().try_get_matches_from(&args) else { panic!("{name} is accepted") };
        lotar::cli::command_tip::name_working_command(&mut error, &args);
        assert_eq!(tips(&error.to_string()), [format!("the command is 'lotar task {name}'")]);
        checked += 1;
    }
    assert!(checked > 5, "{checked}");
}

#[test]
fn search_and_assign_name_only_the_command_that_does_it() {
    assert_eq!(tips(&refused(&["search", "dad"])), ["the command is 'lotar list'"]);
    assert_eq!(tips(&refused(&["assign", "T-1", "bob"])), ["the command is 'lotar assignee'"]);
}

#[test]
fn a_link_option_on_edit_names_relationships_add() {
    for (args, option) in [
        (&["edit", "T-1", "--depends-on", "T-2"][..], "--depends-on"),
        (&["edit", "--parent=T-2", "T-1"], "--parent"),
        (&["task", "-p", "T", "update", "T-1", "--related", "T-2"], "--related"),
    ] {
        let stderr = refused(args);
        assert_eq!(tips(&stderr), [format!("to link tasks, write 'lotar task relationships add <ID> {option} <TARGET>'")], "{stderr}");
        assert!(!stderr.contains("--project"), "{stderr}");
    }
}

#[test]
fn other_unknown_words_keep_the_error() {
    let error = |args: &[&str]| lotar::cli::Cli::command().try_get_matches_from([&["lotar"], args].concat()).unwrap_err().to_string();
    for args in [
        &["bogus"][..],
        &["lst"],
        &["sprint", "history"],
        &["edit", "T-1", "--bogus"],
        &["show", "T-1", "--related", "T-2"],
        &["agent", "list"],
        &["agent", "queue", "bogus"],
        &["agent", "queue", "show"],
        &["task", "relationships", "T-1", "list"],
        &["task", "relationships", "bogus", "T-1"],
    ] {
        assert_eq!(refused(args).trim_end(), error(args).trim_end(), "{args:?}");
    }
}

#[test]
fn list_after_agent_queue_names_the_bare_command() {
    for args in [
        &["agent", "queue", "list"][..],
        &["agent", "queue", "ls"],
        &["--tasks-dir", "elsewhere", "agent", "queue", "list"],
        &["agent", "-p", "T", "queue", "--tasks-dir", "elsewhere", "list"],
    ] {
        let stderr = refused(args);
        assert!(stderr.contains(&format!("unrecognized subcommand '{}'", args.last().unwrap())), "{stderr}");
        assert_eq!(tips(&stderr), ["the command is 'lotar agent queue'"], "{args:?}");
    }
}

#[test]
fn list_after_task_relationships_names_the_command_with_the_id() {
    for word in ["list", "ls", "show"] {
        for (args, id) in [
            (&["task", "relationships", word, "T-1"][..], "T-1"),
            (&["task", "relationships", word], "<ID>"),
            (&["-p", "T", "task", "relationships", word, "1"], "1"),
            (&["task", "--tasks-dir", "elsewhere", "relationships", "-p", "T", word, "--kind", "related", "T-1"], "T-1"),
            (&["task", "relationships", "--tasks-dir=elsewhere", word, "-p", "T"], "<ID>"),
            (&["task", "relationships", word, "add"], "<ID>"),
        ] {
            let stderr = refused(args);
            assert!(stderr.contains(&format!("unrecognized subcommand '{word}'")), "{stderr}");
            assert!(!stderr.contains("cannot be used with"), "{stderr}");
            assert_eq!(tips(&stderr), [format!("the command is 'lotar task relationships {id}'")], "{args:?}");
        }
    }
}

#[test]
fn a_refused_list_word_changes_nothing_and_the_bare_commands_work() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let run = |args: &[&str]| lotar_in(root).output_of(args);
    for args in [&["add", "One", "-p", "TEST"][..], &["add", "Two", "-p", "TEST"], &["task", "relationships", "add", "TEST-1", "TEST-2", "--kind", "related"]] {
        let out = run(args);
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }
    let ticket = root.join(".tasks/TEST/1.yml");
    let before = std::fs::read_to_string(&ticket).unwrap();
    let queue = run(&["agent", "queue"]);
    assert!(queue.status.success(), "{}", String::from_utf8_lossy(&queue.stderr));

    for args in [&["agent", "queue", "list"][..], &["task", "relationships", "list", "TEST-1"], &["task", "relationships", "show"]] {
        assert_eq!(run(args).status.code(), Some(1), "{args:?}");
    }

    assert_eq!(std::fs::read_to_string(&ticket).unwrap(), before);
    assert_eq!(run(&["agent", "queue"]).stdout, queue.stdout);
    let links = run(&["task", "relationships", "TEST-1"]);
    assert!(links.status.success() && String::from_utf8_lossy(&links.stdout).contains("TEST-2"), "{links:?}");
    assert!(run(&["task", "relationships", "check"]).status.success());
    assert!(run(&["agent", "queue", "holds"]).status.success());
}

#[test]
fn agent_list_keeps_its_tip() {
    let stderr = refused(&["agent", "list"]);
    assert!(stderr.contains("list-running") && stderr.contains("list-jobs"), "{stderr}");
}
