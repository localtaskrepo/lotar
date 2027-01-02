//! DEV-1750: `lotar <command> -h` is a short list of the command's options;
//! `--help` prints that list, then the whole page.

use crate::common::cli::{Run, lotar_in};
use clap::Command;
use lotar::cli::subcommand_help::{HelpRequest, for_flag};

fn short(command: &str) -> String {
    match for_flag(command, &[], false) {
        HelpRequest::Subcommand(text) => text,
        other => panic!("{command}: no short help: {other:?}"),
    }
}

fn built() -> Command {
    let mut cli = lotar::cli::base_command();
    cli.build();
    cli
}

/// Whether a line of `help` starts with this option (`-t, --type`, `--status`, `--fields[=<NAMES>]`).
fn lists_option(help: &str, long: &str) -> bool {
    help.lines().any(|line| {
        let line = line.trim_start();
        line.starts_with('-') && line.split([' ', ',', '[']).take(3).any(|word| word == format!("--{long}"))
    })
}

#[test]
fn the_short_help_names_every_option_and_subcommand() {
    for command in built().get_subcommands().filter(|command| command.get_name() != "help") {
        let name = command.get_name();
        let help = short(name);
        for arg in command.get_arguments().filter(|arg| !arg.is_hide_set()) {
            match arg.get_long() {
                Some(long) => assert!(lists_option(&help, long), "{name}: --{long} missing:\n{help}"),
                None => assert!(help.contains(&arg.to_string()), "{name}: {arg} missing:\n{help}"),
            }
        }
        for sub in command.get_subcommands().filter(|sub| !sub.is_hide_set() && sub.get_name() != "help") {
            assert!(help.lines().any(|line| line.split_whitespace().next() == Some(sub.get_name())), "{name}: {} missing:\n{help}", sub.get_name());
        }
        assert!(help.lines().count() <= 60, "{name}: {} lines", help.lines().count());
    }
}

#[test]
fn the_help_flag_prints_the_short_list_and_then_the_page() {
    let dir = tempfile::tempdir().unwrap();
    for command in ["add", "comment", "task"] {
        let short = lotar_in(dir.path()).stdout_ok(&[command, "-h"]);
        let list = short.strip_suffix(&format!("\nFull page: lotar {command} --help\n")).unwrap_or_else(|| panic!("{short}"));
        let page = lotar_in(dir.path()).stdout_ok(&["help", command]);
        let full = lotar_in(dir.path()).stdout_ok(&[command, "--help"]);
        assert_eq!(full, format!("{list}\n{page}"), "{command}");
        assert_eq!(lotar_in(dir.path()).stdout_ok(&[command, "-h", "--help"]), full, "{command}: --help wins");
    }
}

/// A folder with ticket AUTH-12 and the files the examples read.
fn workspace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    lotar_in(dir.path()).stdout_ok(&["add", "First", "-p", "AUTH"]);
    let project = dir.path().join(".tasks/AUTH");
    std::fs::rename(project.join("1.yml"), project.join("12.yml")).unwrap();
    std::fs::write(dir.path().join("description.md"), "From the file\n").unwrap();
    std::fs::write(dir.path().join("comment.md"), "From the file\n").unwrap();
    dir
}

/// Runs a command line as a shell would: quotes group words, `< file` is stdin.
fn run_line(dir: &std::path::Path, line: &str) -> String {
    let (command, stdin) = line.split_once(" < ").map_or((line, None), |(command, file)| (command, Some(file.trim())));
    let args: Vec<String> = command
        .split('"')
        .enumerate()
        .flat_map(|(i, part)| if i % 2 == 1 { vec![part.to_string()] } else { part.split_whitespace().map(String::from).collect() })
        .collect();
    let mut cmd = crate::common::lotar_cmd().unwrap();
    cmd.current_dir(dir).args(&args);
    if let Some(file) = stdin {
        cmd.write_stdin(std::fs::read(dir.join(file)).unwrap());
    }
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{line}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn the_examples_run() {
    let dir = workspace();
    for command in ["add", "comment"] {
        let help = short(command);
        let examples: Vec<&str> = help.lines().filter_map(|line| line.strip_prefix("  lotar ")).collect();
        assert_eq!(examples.len(), 3, "{help}");
        for example in examples {
            run_line(dir.path(), example.split("   (").next().unwrap());
        }
    }
}

/// The `lotar add` line of the job prompt, with its placeholders filled in.
#[test]
fn the_job_instructions_add_command_runs() {
    let docs = std::fs::read_to_string(std::path::Path::new(env!("REPO_ROOT")).join("docs/help/agent-instructions.md")).unwrap();
    let line = docs.lines().find_map(|line| line.strip_prefix("\"${{lotar.bin}}\" add ")).expect("an add command in the LoTaR CLI block");
    let mut command = format!("add {}", line.split('#').next().unwrap());
    for (placeholder, value) in
        [("<title>", "Found it"), ("<TYPE>", "bug"), ("<PRIORITY>", "high"), ("<TAG>", "web"), ("<ID>", "AUTH-12"), ("<file>", "description.md")]
    {
        assert!(command.contains(placeholder), "{placeholder}: {command}");
        command = command.replace(placeholder, value);
    }
    let dir = workspace();
    let created: serde_json::Value = serde_json::from_str(&run_line(dir.path(), &command)).unwrap();
    assert_eq!(created["task"]["description"], "From the file", "{created}");
    assert_eq!(created["task"]["relationships"]["related"][0], "AUTH-12", "{created}");
}

/// DEV-2601: the job prompt's edit and upload lines run as written: several boxes in one edit,
/// a tag added and one removed, several files in one upload.
#[test]
fn the_job_instructions_edit_and_upload_commands_run() {
    let docs = std::fs::read_to_string(std::path::Path::new(env!("REPO_ROOT")).join("docs/help/agent-instructions.md")).unwrap();
    let command = |start: &str| {
        let line = docs.lines().find_map(|line| line.strip_prefix("\"${{lotar.bin}}\" ").filter(|line| line.starts_with(start)));
        line.expect(start).split('#').next().unwrap().replace("${{ticket.id}}", "AUTH-12")
    };
    let dir = workspace();
    run_line(dir.path(), "task edit AUTH-12 --tag old -D \"- [ ] one\n- [ ] two\n- [ ] three\"");

    let edit = command("task edit ")
        .replace("--check <N|text>", "--check 1 --check three")
        .replace("<text>", "Added")
        .replace("--tag <TAG>", "--tag new")
        .replace("--untag <TAG>", "--untag old");
    run_line(dir.path(), &edit);
    run_line(dir.path(), &command("task reference add upload ").replace("<FILE>...", "description.md comment.md"));

    let shown: serde_json::Value = serde_json::from_str(&run_line(dir.path(), "show AUTH-12 --format json")).unwrap();
    let task = shown.get("task").unwrap_or(&shown);
    assert_eq!(task["description"], "- [x] one\n- [ ] two\n- [x] three\n\nAdded", "{shown}");
    assert_eq!(task["tags"], serde_json::json!(["new"]), "{shown}");
    assert_eq!(task["references"].as_array().map(Vec::len), Some(2), "{shown}");
}

/// DEV-2603: both ways the job prompt links a waiting ticket run as written, and `show` lists
/// the link on the ticket that waits.
#[test]
fn the_job_instructions_depends_on_forms_link_the_waiting_ticket() {
    let docs = std::fs::read_to_string(std::path::Path::new(env!("REPO_ROOT")).join("docs/help/agent-instructions.md")).unwrap();
    let line = |start: &str| docs.lines().find_map(|line| line.strip_prefix("\"${{lotar.bin}}\" ").filter(|line| line.starts_with(start))).expect(start);
    let dir = workspace();
    let add = |title: &str, options: &str| {
        let created: serde_json::Value = serde_json::from_str(&run_line(dir.path(), &format!("add \"{title}\" {options} --format json"))).unwrap();
        created["task"]["id"].as_str().expect("an ID").to_string()
    };

    let other = add("Other", "");
    let (link, note) = line("task relationships add ").split_once('#').unwrap();
    assert_eq!(note.trim(), "this ticket waits for <OTHER-ID>");
    run_line(dir.path(), &link.replace("${{ticket.id}}", "AUTH-12").replace("<OTHER-ID>", &other));

    let (_, option) = line("add ").split_once("if it waits: ").unwrap();
    let new = add("New", &option.split(';').next().unwrap().replace("<ID>", &other));

    for waiting in ["AUTH-12", new.as_str()] {
        let shown = run_line(dir.path(), &format!("show {waiting}"));
        assert!(shown.contains(&format!("Depends on: {other}")), "{shown}");
    }
    let shown = run_line(dir.path(), &format!("show {other}"));
    assert!(shown.contains("Blocks: ") && !shown.contains("Depends on"), "{shown}");
}
