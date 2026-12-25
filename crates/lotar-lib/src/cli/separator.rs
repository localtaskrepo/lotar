//! Options after `--` in a call that takes a query (DEV-1811): there
//! `--limit 100` is two search words, which looks like "nothing found".

use clap::Command;
use clap::error::ErrorKind;

use super::dash_text::{long_option, takes_next};
use super::preprocess::{command_index, normalize_args, q_field_key, query_start, starts_with_exclusion};
use super::subcommand_help::built_cli;

/// What to say when options follow `--` in `args`, the command line as typed:
/// their names, and the same call without `--` when that means what was meant.
pub fn options_as_text_warning(args: &[String]) -> Option<String> {
    // Every run comes through here: build the command tree only when it is needed.
    if !args.iter().any(|arg| arg == "--") {
        return None;
    }
    let start = query_start(args)?;
    let cli = built_cli();
    let first = command_index(args)?;
    let mut command = cli.find_subcommand(&args[first])?;
    if first + 1 < start {
        command = command.find_subcommand(&args[start - 1])?;
    }
    let separator = separator_index(command, args, start)?;

    let mut options: Vec<String> = Vec::new();
    let mut same_without = true;
    let mut idx = separator + 1;
    while let Some(arg) = args.get(idx) {
        if is_option(command, arg) {
            let name = format!("`{arg}`");
            if !options.contains(&name) {
                options.push(name);
            }
            if takes_next(command, arg, args.get(idx + 1)) {
                idx += 1;
            }
        } else if arg.starts_with('-') && arg != "-" {
            // `-quarter=Q1 merge` is `-q` with its query unless the field is declared.
            same_without &= starts_with_exclusion(arg) && (command.get_name() != "list" || q_field_key(arg).is_none());
        }
        idx += 1;
    }
    if options.is_empty() {
        return None;
    }
    let (are, them) = if options.len() == 1 { ("is search text, not an option", "it") } else { ("are search text, not options", "them") };
    let without: Vec<String> = [&args[..separator], &args[separator + 1..]].concat();
    let advice = if same_without && is_accepted(&cli, &without) {
        let words: Vec<String> = without[1..].iter().map(|word| shell_word(word)).collect();
        format!("To use {them}: lotar {}", words.join(" "))
    } else {
        format!("To use {them}, put {them} before `--`.")
    };
    Some(format!("{} after `--` {are}. {advice}", options.join(", ")))
}

/// Whether one of the query words of `lotar list` is an option: only those
/// after `--` can be.
pub fn has_list_option(query: &[String]) -> bool {
    let cli = built_cli();
    cli.find_subcommand("list").is_some_and(|list| query.iter().any(|word| is_option(list, word)))
}

/// Index of the `--` that ends the options, not one that is a value (`--search --`).
fn separator_index(command: &Command, args: &[String], start: usize) -> Option<usize> {
    let mut idx = start;
    while let Some(arg) = args.get(idx) {
        if arg == "--" {
            return Some(idx);
        }
        idx += if takes_next(command, arg, args.get(idx + 1)) { 2 } else { 1 };
    }
    None
}

/// Whether `arg` is exactly an option of `command`: `--limit`, `--limit=100` or
/// `-s`. `-sTodo` could as well be an excluded word.
fn is_option(command: &Command, arg: &str) -> bool {
    let option = if let Some(long) = arg.strip_prefix("--") {
        match long.split_once('=') {
            Some((name, _)) => long_option(command, name).filter(|option| option.get_action().takes_values()),
            None => long_option(command, long),
        }
    } else {
        let mut chars = arg.strip_prefix('-').unwrap_or_default().chars();
        let short = chars.next().filter(|_| chars.next().is_none());
        short.and_then(|short| command.get_arguments().find(|option| option.get_short() == Some(short)))
    };
    // `--query-term` and the like are internal; `--verbose` is only left out of the help.
    option.is_some_and(|option| !option.is_hide_set() || option.is_global_set())
}

fn is_accepted(cli: &Command, args: &[String]) -> bool {
    normalize_args(args).is_ok_and(|args| match cli.clone().try_get_matches_from(args) {
        Ok(_) => true,
        Err(error) => error.kind() == ErrorKind::DisplayHelp,
    })
}

/// `word` as it is typed in a shell, quoted only when it has to be.
pub fn shell_word(word: &str) -> String {
    let plain = !word.is_empty() && !word.starts_with('=') && word.chars().all(|c| c.is_alphanumeric() || "-_./,:@=".contains(c));
    if plain { word.to_string() } else { crate::services::agent_hosts::quote(word) }
}
