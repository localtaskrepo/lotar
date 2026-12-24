//! The tip of an error for a command or option that has another name in lotar (DEV-1764).

use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{Args, Command, Error};

use super::args::AddRelationshipArgs;
use super::subcommand_help::{TASK_GROUP, built_cli, next_word};

/// Words of other tools, and the top-level command that does it here.
const OTHER_NAMES: [(&str, &str); 2] = [("search", "list"), ("assign", "assignee")];

/// Put the command that works in place of Clap's guesses from the spelling;
/// `args` is the command line. An error without such a command stays as it is.
pub fn name_working_command(error: &mut Error, args: &[String]) {
    let tip = match error.kind() {
        ErrorKind::InvalidSubcommand => subcommand_tip(args),
        ErrorKind::UnknownArgument => edit_link_tip(error, args),
        _ => None,
    };
    let Some(tip) = tip else { return };
    error.remove(ContextKind::SuggestedSubcommand);
    if error.remove(ContextKind::SuggestedArg).is_some() {
        // Clap's usage names the option it guessed.
        error.remove(ContextKind::Usage);
    }
    error.insert(ContextKind::Suggested, ContextValue::StyledStrs(vec![tip.into()]));
}

/// For a first word that is no command: the one that does it, or the `lotar task` action of that name.
fn subcommand_tip(args: &[String]) -> Option<String> {
    let word = &args[super::preprocess::command_index(args)?];
    let cli = built_cli();
    if cli.find_subcommand(word).is_some() {
        // The unknown word is a later one, such as `lotar sprint history`.
        return None;
    }
    let command = match OTHER_NAMES.iter().find(|(other, _)| other == word) {
        Some((_, command)) => (*command).to_string(),
        None => format!("{TASK_GROUP} {}", cli.find_subcommand(TASK_GROUP)?.find_subcommand(word)?.get_name()),
    };
    Some(format!("the command is 'lotar {command}'"))
}

/// For `lotar edit` or `lotar task edit` with a link option of `lotar add`.
fn edit_link_tip(error: &Error, args: &[String]) -> Option<String> {
    let Some(ContextValue::String(option)) = error.get(ContextKind::InvalidArg) else {
        return None;
    };
    let links = AddRelationshipArgs::augment_args(Command::new("links"));
    if !links.get_arguments().filter_map(|arg| arg.get_long()).any(|long| option.strip_prefix("--") == Some(long)) {
        return None;
    }
    let cli = built_cli();
    let mut idx = super::preprocess::command_index(args)?;
    let mut command = cli.find_subcommand(&args[idx])?;
    if command.get_name() == TASK_GROUP {
        idx = next_word(command, args, idx + 1)?;
        command = command.find_subcommand(&args[idx])?;
    }
    (command.get_name() == "edit").then(|| format!("to link tasks, write 'lotar task relationships add <ID> {option} <TARGET>'"))
}
