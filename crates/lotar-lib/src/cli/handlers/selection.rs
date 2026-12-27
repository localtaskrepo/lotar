//! What a query says about itself on the commands besides `lotar list`: the
//! `--select` of commands that change tickets, and the backlogs (DEV-2063).

use crate::config::types::ResolvedConfig;
use crate::errors::LoTaRResult;
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::filter_hints::workspace_hints;
use crate::services::task_list::{self, TaskQuery, TaskQueryInput};
use crate::storage::manager::Storage;
use crate::workspace::TasksDirectoryResolver;
use jiff::Timestamp;

/// The tickets the `--select` query `text` picks, added to the flags in
/// `input`. Refuses a query that leaves nothing out because of a misspelled
/// filter, and hints at one that finds nothing.
pub(crate) fn select_ids(
    mut input: TaskQueryInput,
    text: &str,
    storage: &Storage,
    config: &ResolvedConfig,
    resolver: &TasksDirectoryResolver,
    renderer: &OutputRenderer,
) -> LoTaRResult<Vec<String>> {
    input.add_search(&crate::utils::search_syntax::parse(text)).map_err(|err| err.cli_message())?;
    let query = input.resolve(config, &resolver.path).map_err(|err| err.cli_message())?;
    let ids: Vec<String> = task_list::run(storage, &query, Timestamp::now()).into_iter().map(|(id, _)| id).collect();
    if ids.is_empty() {
        emit_hints(text, true, &query, resolver, renderer);
    } else {
        refuse_misspelled(text, &query, resolver, renderer)?;
    }
    Ok(ids)
}

/// An error when `text` excludes a word that looks like a misspelled filter,
/// in the cases where `lotar list` warns although it found tickets: the
/// change would reach the tickets meant to be left out.
pub(crate) fn refuse_misspelled(text: &str, query: &TaskQuery, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let hints = hints(text, false, query, resolver, renderer);
    if hints.is_empty() {
        return Ok(());
    }
    Err(format!("{} No ticket was changed. To leave out tickets with that text, quote it after the minus: -\"key:value\".", hints.join(" ")).into())
}

/// Print the hints about misspelled filters in `text`, as `lotar list` does.
/// None in JSON.
pub(crate) fn emit_hints(text: &str, nothing_found: bool, query: &TaskQuery, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) {
    if matches!(renderer.format, OutputFormat::Json) {
        return;
    }
    for hint in hints(text, nothing_found, query, resolver, renderer) {
        renderer.emit_warning(hint);
    }
}

fn hints(text: &str, nothing_found: bool, query: &TaskQuery, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Vec<String> {
    workspace_hints(text, nothing_found, query, resolver, |err| {
        renderer.log_debug(format_args!("could not check the fields of the query: {err}"));
    })
}
