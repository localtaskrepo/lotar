//! What a request for help shows (DEV-1637): a help page, or the usage,
//! arguments and options of one subcommand, which clap knows from `args`.

use clap::{Arg, Command};

#[derive(Debug, PartialEq, Eq)]
pub enum HelpRequest {
    /// The page of this topic (docs/help).
    Page(String),
    /// A command's list of options, ready to print, then the page of `topic`.
    ListAndPage { list: String, topic: String },
    /// The overview of all commands.
    Overview,
    /// The usage, arguments and options of one command, ready to print.
    Subcommand(String),
    /// The message for a word that is no subcommand of its group.
    UnknownSubcommand(String),
}

// Its subcommands also answer `lotar help <word>` when no page does (DEV-1651).
pub(super) const TASK_GROUP: &str = "task";

/// `lotar help <topic>` and `lotar help <group> <subcommand>`; `rest` is what follows `help`.
pub fn for_topic(rest: &[String]) -> HelpRequest {
    let cli = built_cli();
    let Some(idx) = next_word(&cli, rest, 0) else {
        return HelpRequest::Overview;
    };
    let topic = &rest[idx];
    let Some(command) = cli.find_subcommand(topic) else {
        let below_task = cli.find_subcommand(TASK_GROUP).filter(|task| !crate::help::has_page(topic) && task.find_subcommand(topic).is_some());
        return below_task.and_then(|task| descend(task, &rest[idx..])).unwrap_or_else(|| HelpRequest::Page(topic.clone()));
    };
    // A single word always names a page, also `edit`: `lotar help edit` is `lotar help task`.
    descend(command, &rest[idx + 1..]).unwrap_or_else(|| HelpRequest::Page(topic.clone()))
}

/// `lotar <command> … --help`, or `-h` when not `full`; `rest` is what follows
/// the command word. For a command with a page, `-h` prints only its options and
/// `--help` the page after them (DEV-1750); a subcommand's help is the same for both.
pub fn for_flag(command_word: &str, rest: &[String], full: bool) -> HelpRequest {
    let cli = built_cli();
    let Some(command) = cli.find_subcommand(command_word) else {
        return HelpRequest::Overview;
    };
    if let Some(request) = descend(command, rest) {
        return request;
    }
    // `edit`, `init`, `pull` and the like are answered by another command's page.
    let shares_page = cli.find_subcommand(page_of(command)).is_some_and(|owner| owner.get_name() != command.get_name());
    if shares_page {
        return HelpRequest::Subcommand(render(command, command));
    }
    let list = render_list(command, "Print this list; --help adds the full page");
    if full {
        return HelpRequest::ListAndPage { list, topic: command_word.to_string() };
    }
    HelpRequest::Subcommand(format!("{list}\nFull page: lotar {} --help", command.get_name()))
}

/// `lotar <group> help <subcommand>`, the same as `lotar <group> <subcommand> --help`;
/// `None` when no group's `help` was asked, or it names no subcommand (`lotar task help`).
pub fn for_help_word(command_word: &str, rest: &[String]) -> Option<HelpRequest> {
    // Every run comes through here: build the whole command tree only when the word is there.
    if !rest.iter().any(|word| word == "help") {
        return None;
    }
    let cli = built_cli();
    let (request, help_word) = walk(cli.find_subcommand(command_word)?, rest);
    request.filter(|_| help_word)
}

/// The help of the subcommand `rest` names below `top`; `None` when it names none.
fn descend(top: &Command, rest: &[String]) -> Option<HelpRequest> {
    walk(top, rest).0
}

/// `descend`, and whether a group's own `help` was among the words; it is skipped.
fn walk(top: &Command, mut rest: &[String]) -> (Option<HelpRequest>, bool) {
    let mut command = top;
    let mut help_word = false;
    while command.has_subcommands()
        && let Some(idx) = next_word(command, rest, 0)
    {
        if rest[idx] == "help" {
            help_word = true;
        } else if let Some(sub) = command.find_subcommand(&rest[idx]) {
            command = sub;
        } else {
            return (Some(HelpRequest::UnknownSubcommand(unknown(command, &rest[idx]))), help_word);
        }
        rest = &rest[idx + 1..];
    }
    ((!std::ptr::eq(command, top)).then(|| HelpRequest::Subcommand(render(command, top))), help_word)
}

/// All commands with the global options and full names (`lotar task edit`) filled in.
pub(super) fn built_cli() -> Command {
    let mut cli = super::base_command();
    cli.build();
    cli
}

/// Index of the first token from `idx` on that is neither an option of
/// `command` nor such an option's value.
pub(super) fn next_word(command: &Command, tokens: &[String], mut idx: usize) -> Option<usize> {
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
    format!("{}\nFull page: lotar help {}", render_list(command, "Print help"), page_of(top))
}

/// clap's own list, one line per option, so no option can be missing.
fn render_list(command: &Command, about_help: &'static str) -> String {
    let mut command = command.clone().mut_arg("help", |arg| arg.help(about_help));
    if command.has_subcommands() {
        command = command.mut_subcommand("help", |help| help.hide(true));
    }
    command.render_help().to_string()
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
