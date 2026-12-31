//! What a query says about itself on the commands besides `lotar list`: the
//! `--select` of commands that change tickets, and the backlogs (DEV-2063).

use crate::config::types::ResolvedConfig;
use crate::errors::{LoTaRError, LoTaRResult};
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::filter_hints;
use crate::services::task_list::{self, TaskQuery, TaskQueryInput};
use crate::storage::manager::Storage;
use crate::workspace::TasksDirectoryResolver;
use jiff::Timestamp;

/// The tickets the `--select` query `text` picks, added to the flags in
/// `input`. Refuses a query that leaves nothing out because of a misspelled
/// filter or one without a value, and hints at one that finds nothing.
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
    let ids: Vec<String> = task_list::run_shared(storage, &query, Timestamp::now()).into_iter().map(|(id, _)| id).collect();
    refuse_misspelled(text, ids.is_empty(), &query, resolver, renderer)?;
    if ids.is_empty() {
        emit_hints(text, true, &query, resolver, renderer);
    }
    Ok(ids)
}

/// [`filter_hints::refuse_misspelled`], with a failure in the debug log.
pub(crate) fn refuse_misspelled(
    text: &str,
    nothing_found: bool,
    query: &TaskQuery,
    resolver: &TasksDirectoryResolver,
    renderer: &OutputRenderer,
) -> LoTaRResult<()> {
    Ok(filter_hints::refuse_misspelled(text, nothing_found, query, resolver, |err| log_failure(renderer, err))?)
}

/// Print the hints about the filters in `text`, as `lotar list` does.
/// None in JSON.
pub(crate) fn emit_hints(text: &str, nothing_found: bool, query: &TaskQuery, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) {
    if matches!(renderer.format, OutputFormat::Json) {
        return;
    }
    for hint in filter_hints::workspace_hints(text, nothing_found, query, resolver, |err| log_failure(renderer, err)) {
        renderer.emit_warning(hint);
    }
}

fn log_failure(renderer: &OutputRenderer, err: &LoTaRError) {
    renderer.log_debug(format_args!("could not check the fields of the query: {err}"));
}
