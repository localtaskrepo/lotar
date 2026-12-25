//! A title or comment that starts with a dash (DEV-1677), as in
//! `lotar comment AB-1 "- bullet one"`, which Clap alone reads as an option.
//! So does a due date such as `-1d` (DEV-1760).

use clap::error::ErrorKind;
use clap::{Arg, Command};
use std::path::Path;

use super::subcommand_help::{built_cli, next_word};
use crate::utils::text_search::typo_distance;

/// What an argument with a dash in front and white space in it is.
#[derive(Debug, PartialEq, Eq)]
enum DashText {
    /// No option can look like this: it is the title or comment, at this index.
    Text(usize),
    /// Clap takes it as an option, so the title or comment is missing.
    Option(usize),
}

struct TextCommand<'a> {
    command: &'a Command,
    /// The words that name the command, as given: `["task", "add"]`.
    path: Vec<&'a str>,
    /// Index of the first argument after those words.
    start: usize,
    is_comment: bool,
}

/// Pass a title or comment that starts with a dash after `--`. Fails when a
/// comment would lose its beginning to a short option (`-m is ignored`).
pub fn route_dash_text(args: &[String]) -> Result<Vec<String>, String> {
    if !has_candidate(args) {
        return Ok(args.to_vec());
    }
    let cli = built_cli();
    let Some(target) = text_command(&cli, args) else {
        return Ok(args.to_vec());
    };
    match find(&cli, &target, args) {
        Some(DashText::Text(idx)) => {
            let mut routed = args.to_vec();
            let text = routed.remove(idx);
            if !routed[target.start..].iter().any(|arg| arg == "--") {
                routed.push("--".to_string());
            }
            routed.push(text);
            Ok(routed)
        }
        Some(DashText::Option(idx)) if target.is_comment && loses_text(target.command, &args[idx]) => Err(hint(&target, &args[idx])),
        _ => Ok(args.to_vec()),
    }
}

/// The working form, for the error Clap shows when it read the text as an option.
pub fn dash_text_hint(args: &[String]) -> Option<String> {
    if !has_candidate(args) {
        return None;
    }
    let cli = built_cli();
    let target = text_command(&cli, args)?;
    match find(&cli, &target, args)? {
        DashText::Option(idx) => Some(hint(&target, &args[idx])),
        DashText::Text(_) => None,
    }
}

fn hint(target: &TextCommand, arg: &str) -> String {
    let command = target.path.join(" ");
    let (text, form) = if target.is_comment { ("comment", "<TASK_ID> -m \"<text>\"") } else { ("title", "-- \"<text>\"") };
    format!("'{arg}' was read as an option. To save it as the {text}, write `lotar {command} {form}`.")
}

/// Every run comes through here: build the command tree only when it is needed.
fn has_candidate(args: &[String]) -> bool {
    args.iter().skip(1).take_while(|arg| *arg != "--").any(|arg| is_candidate(arg))
}

fn is_candidate(arg: &str) -> bool {
    arg.starts_with('-') && arg.contains(char::is_whitespace)
}

fn text_command<'a>(cli: &'a Command, args: &'a [String]) -> Option<TextCommand<'a>> {
    let (command, path, start) = named_command(cli, args)?;
    let is_comment = command.get_name() == "comment";
    (is_comment || command.get_name() == "add").then_some(TextCommand { command, path, start, is_comment })
}

/// The command `args` name, the words that name it, and the index after them.
fn named_command<'a>(cli: &'a Command, args: &'a [String]) -> Option<(&'a Command, Vec<&'a str>, usize)> {
    let mut idx = super::preprocess::command_index(args)?;
    let mut path = vec![args[idx].as_str()];
    let mut command = cli.find_subcommand(&args[idx])?;
    if command.get_name() == "task" {
        idx = next_word(command, args, idx + 1)?;
        path.push(&args[idx]);
        command = command.find_subcommand(&args[idx])?;
    }
    Some((command, path, idx + 1))
}

/// Attach a due date such as `-1d` to its option (`--due=-1d`), or pass it to
/// `due-date` after `--`. No option starts with a digit, so everything else
/// with a dash in front keeps Clap's reading and errors.
pub fn route_negative_due(mut args: Vec<String>) -> Vec<String> {
    let is_offset = |arg: &String| arg.strip_prefix('-').is_some_and(|rest| rest.starts_with(|first: char| first.is_ascii_digit()));
    // Every run comes through here: build the command tree only when it is needed.
    if !args.iter().skip(1).take_while(|arg| *arg != "--").any(is_offset) {
        return args;
    }
    let cli = built_cli();
    let Some((command, _, mut idx)) = named_command(&cli, &args) else {
        return args;
    };
    while let Some(arg) = args.get(idx).filter(|arg| *arg != "--") {
        if takes_next(command, arg, args.get(idx + 1)) {
            if is_due_option(command, arg) && args.get(idx + 1).is_some_and(is_offset) {
                let offset = args.remove(idx + 1);
                let equals = if args[idx].starts_with("--") { "=" } else { "" };
                args[idx] = format!("{}{equals}{offset}", args[idx]);
                return args;
            }
            idx += 1;
        } else if command.get_name() == "due-date" && is_offset(arg) {
            let offset = args.remove(idx);
            if !args[idx..].iter().any(|arg| arg == "--") {
                args.push("--".to_string());
            }
            args.push(offset);
            return args;
        }
        idx += 1;
    }
    args
}

fn is_due_option(command: &Command, arg: &str) -> bool {
    let option = match arg.strip_prefix("--") {
        Some(name) => long_option(command, name),
        None => short_option(command, arg).map(|(option, _)| option),
    };
    option.is_some_and(|option| option.get_id() == "due")
}

/// The argument that is, or was meant as, the title or comment; `None` when
/// there is none or another argument already is the text.
fn find(cli: &Command, target: &TextCommand, args: &[String]) -> Option<DashText> {
    let mut words = 0;
    let mut candidates = Vec::new();
    let mut idx = target.start;
    while let Some(arg) = args.get(idx) {
        if arg == "--" {
            words += args.len() - idx - 1;
            break;
        }
        if is_candidate(arg) {
            candidates.push(idx);
        } else if arg == "-" || !arg.starts_with('-') {
            words += 1;
        } else if takes_next(target.command, arg, args.get(idx + 1)) {
            idx += 1;
        }
        idx += 1;
    }
    if words != usize::from(target.is_comment) {
        return None;
    }
    let text = candidates.iter().find(|idx| !is_option(cli, target, &args[**idx]));
    text.map(|idx| DashText::Text(*idx)).or_else(|| candidates.first().map(|idx| DashText::Option(*idx)))
}

/// Whether Clap accepts `arg` as an option with its value. `--name=value`
/// also counts when only the value is wrong or the name is a misspelled
/// option, so Clap's own error says so.
fn is_option(cli: &Command, target: &TextCommand, arg: &str) -> bool {
    let probe = std::iter::once("lotar").chain(target.path.iter().copied()).chain(["1", arg]);
    let Err(error) = cli.clone().try_get_matches_from(probe) else {
        return true;
    };
    if matches!(error.kind(), ErrorKind::MissingRequiredArgument | ErrorKind::ArgumentConflict) {
        return true;
    }
    let name = arg.strip_prefix("--").and_then(|long| long.split_once('=')).map(|(name, _)| name);
    name.is_some_and(|name| target.command.get_arguments().flat_map(long_names).any(|long| typo_distance(name, long).is_some()))
}

/// Whether a comment read as this short option would lose its beginning.
/// `-m"two words"` and `-F"my notes.txt"` stay options.
fn loses_text(command: &Command, arg: &str) -> bool {
    short_option(command, arg).is_some_and(|(option, value)| {
        value.starts_with(char::is_whitespace)
            || match option.get_id().as_str() {
                "message" => false,
                "file" => !Path::new(value).exists(),
                _ => true,
            }
    })
}

/// Whether `arg` is an option whose value is the next argument.
pub(super) fn takes_next(command: &Command, arg: &str, next: Option<&String>) -> bool {
    let option = match arg.strip_prefix("--") {
        Some(name) => long_option(command, name).filter(|option| option.get_action().takes_values()),
        None => short_option(command, arg).filter(|(_, value)| value.is_empty()).map(|(option, _)| option),
    };
    option.is_some_and(|option| {
        // `--answer` alone is complete, so what starts with a dash isn't its value.
        let optional = option.get_num_args().is_some_and(|range| range.min_values() == 0);
        !optional || next.is_some_and(|next| !next.starts_with('-'))
    })
}

pub(super) fn long_option<'a>(command: &'a Command, name: &str) -> Option<&'a Arg> {
    command.get_arguments().find(|arg| long_names(arg).any(|long| long == name))
}

fn long_names(arg: &Arg) -> impl Iterator<Item = &str> {
    arg.get_long().into_iter().chain(arg.get_all_aliases().unwrap_or_default())
}

/// The option of a short cluster such as `-nmText` that takes a value, and the
/// value attached to it.
fn short_option<'a, 'b>(command: &'a Command, arg: &'b str) -> Option<(&'a Arg, &'b str)> {
    let mut rest = arg.strip_prefix('-')?.chars();
    while let Some(short) = rest.next() {
        let option = command.get_arguments().find(|arg| arg.get_short() == Some(short))?;
        if option.get_action().takes_values() {
            return Some((option, rest.as_str()));
        }
    }
    None
}
