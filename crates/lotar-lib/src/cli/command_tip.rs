//! The tip of an error for a command or option that has another name in lotar (DEV-1764),
//! or that shows its list without a further word (DEV-2330).

use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{Args, Command, Error};

use super::args::AddRelationshipArgs;
use super::separator::shell_word;
use super::subcommand_help::{TASK_GROUP, built_cli, next_word};

/// Words of other tools, and the top-level command that does it here.
const OTHER_NAMES: [(&str, &str); 2] = [("search", "list"), ("assign", "assignee")];

/// Commands that show their list by themselves, and the words typed after them
/// for it. What such a command needs, its ID, goes in the tip.
const BARE_LISTS: [(&[&str], &[&str], Option<&str>); 2] =
    [(&["agent", "queue"], &["list", "ls"], None), (&[TASK_GROUP, "relationships"], &RELATIONSHIPS_LIST_WORDS, Some("<ID>"))];

const RELATIONSHIPS_LIST_WORDS: [&str; 3] = ["list", "ls", "show"];

/// The ID of `lotar task relationships`. `list` alone would be read as one, so Clap refuses it here.
pub(super) fn parse_relationships_id(value: &str) -> Result<String, String> {
    if RELATIONSHIPS_LIST_WORDS.contains(&value) { Err("this is no task ID".to_string()) } else { Ok(value.to_string()) }
}

/// Put the command that works in place of Clap's guesses from the spelling;
/// `args` is the command line. An error without such a command stays as it is.
pub fn name_working_command(error: &mut Error, args: &[String]) {
    if matches!(error.kind(), ErrorKind::InvalidSubcommand | ErrorKind::ArgumentConflict | ErrorKind::ValueValidation)
        && let Some(refused) = bare_list_error(args)
    {
        *error = refused;
        return;
    }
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

/// For `list` and the like after a command of `BARE_LISTS`: an error about that
/// word, also where Clap took it for the ID and refused what follows it.
fn bare_list_error(args: &[String]) -> Option<Error> {
    let cli = built_cli();
    let mut command = &cli;
    let mut idx = super::preprocess::command_index(args)?;
    let mut path = Vec::new();
    while let Some(sub) = command.find_subcommand(&args[idx]) {
        command = sub;
        path.push(sub.get_name());
        idx = next_word(command, args, idx + 1)?;
    }
    let word = args[idx].as_str();
    let (_, _, id) = BARE_LISTS.iter().find(|(list, words, _)| *list == path && words.contains(&word))?;
    let mut tip = format!("the command is '{}", command.get_bin_name()?);
    if let Some(placeholder) = id {
        let typed = next_word(command, args, idx + 1).map(|next| &args[next]).filter(|next| command.find_subcommand(next).is_none());
        tip.push(' ');
        tip.push_str(&typed.map_or_else(|| (*placeholder).to_string(), |typed| shell_word(typed)));
    }
    tip.push('\'');

    let mut error = Error::new(ErrorKind::InvalidSubcommand).with_cmd(command);
    error.insert(ContextKind::InvalidSubcommand, ContextValue::String(word.to_string()));
    error.insert(ContextKind::Suggested, ContextValue::StyledStrs(vec![tip.into()]));
    error.insert(ContextKind::Usage, ContextValue::StyledStr(command.clone().render_usage()));
    Some(error)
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
