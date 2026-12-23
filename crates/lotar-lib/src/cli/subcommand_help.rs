//! What a request for help shows (DEV-1637): a help page, or the usage,
//! arguments and options of one subcommand, which clap knows from `args`.

use clap::{Arg, Command};

#[derive(Debug, PartialEq, Eq)]
pub enum HelpRequest {
    /// The page of this topic (docs/help).
    Page(String),
    /// The overview of all commands.
    Overview,
    /// One subcommand's help, ready to print.
    Subcommand(String),
    /// The message for a word that is no subcommand of its group.
    UnknownSubcommand(String),
}

/// `lotar help <topic>` and `lotar help <group> <subcommand>`; `rest` is what follows `help`.
pub fn for_topic(rest: &[String]) -> HelpRequest {
    let cli = built_cli();
    let Some(idx) = next_word(&cli, rest, 0) else {
        return HelpRequest::Overview;
    };
    let topic = &rest[idx];
    let Some(command) = cli.find_subcommand(topic) else {
        return HelpRequest::Page(topic.clone());
    };
    // A single word always names a page, also `edit`: `lotar help edit` is `lotar help task`.
    descend(command, &rest[idx + 1..]).unwrap_or_else(|| HelpRequest::Page(topic.clone()))
}

/// `lotar <command> … --help`; `rest` is what follows the command word.
pub fn for_flag(command_word: &str, rest: &[String]) -> HelpRequest {
    let cli = built_cli();
    let Some(command) = cli.find_subcommand(command_word) else {
        return HelpRequest::Overview;
    };
    if let Some(request) = descend(command, rest) {
        return request;
    }
    // `edit`, `init`, `pull` and the like are answered by another command's page.
    let shares_page = cli.find_subcommand(page_of(command)).is_some_and(|owner| owner.get_name() != command.get_name());
    if shares_page { HelpRequest::Subcommand(render(command, command)) } else { HelpRequest::Page(command_word.to_string()) }
}

/// The help of the subcommand `rest` names below `top`; `None` when it names none.
fn descend(top: &Command, mut rest: &[String]) -> Option<HelpRequest> {
    let mut command = top;
    while command.has_subcommands()
        && let Some(idx) = next_word(command, rest, 0)
    {
        let Some(sub) = command.find_subcommand(&rest[idx]) else {
            return Some(HelpRequest::UnknownSubcommand(unknown(command, &rest[idx])));
        };
        command = sub;
        rest = &rest[idx + 1..];
    }
    (!std::ptr::eq(command, top)).then(|| HelpRequest::Subcommand(render(command, top)))
}

/// All commands with the global options and full names (`lotar task edit`) filled in.
fn built_cli() -> Command {
    let mut cli = super::base_command();
    cli.build();
    cli
}

/// Index of the first token from `idx` on that is neither an option of
/// `command` nor such an option's value.
fn next_word(command: &Command, tokens: &[String], mut idx: usize) -> Option<usize> {
    while let Some(token) = tokens.get(idx) {
        if token == "--" {
            return None;
        }
        if !token.starts_with('-') {
            return Some(idx);
        }
        idx += if takes_next_token(command, token) { 2 } else { 1 };
    }
    None
}

fn takes_next_token(command: &Command, token: &str) -> bool {
    let named = |arg: &&Arg| match token.strip_prefix("--") {
        Some(long) => arg.get_long() == Some(long),
        None => arg.get_short().is_some_and(|short| token[1..] == *short.encode_utf8(&mut [0; 4])),
    };
    command.get_arguments().find(named).is_some_and(|arg| arg.get_action().takes_values())
}

fn page_of(command: &Command) -> &str {
    crate::help::page_name(command.get_name())
}

fn render(command: &Command, top: &Command) -> String {
    // `--help` and `-h` print the same, so clap's pointer from one to the other goes.
    let mut command = command.clone().mut_arg("help", |arg| arg.help("Print help"));
    if command.has_subcommands() {
        command = command.mut_subcommand("help", |help| help.hide(true));
    }
    format!("{}\nFull page: lotar help {}", command.render_help(), page_of(top))
}

fn unknown(group: &Command, word: &str) -> String {
    let path = group.get_bin_name().unwrap_or_else(|| group.get_name());
    let subs: Vec<&Command> = group.get_subcommands().filter(|sub| !sub.is_hide_set() && sub.get_name() != "help").collect();
    let width = subs.iter().map(|sub| sub.get_name().len()).max().unwrap_or(0);
    let mut message = format!("Unknown subcommand '{word}' for '{path}'. Its subcommands:\n");
    for sub in subs {
        let about = sub.get_about().map(ToString::to_string).unwrap_or_default();
        message.push_str(&format!("\n  {:width$}  {about}", sub.get_name()));
    }
    message
}
