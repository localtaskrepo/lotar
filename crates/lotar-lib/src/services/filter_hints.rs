//! What `lotar list` and the MCP lists say about a misspelled filter in a
//! query, or one without a value, so it doesn't look like a real "nothing
//! found" (DEV-1644, DEV-1957, DEV-2057, DEV-2404), and its refusal where the
//! query picks tickets to change (DEV-2063, DEV-2068). Also what they say when
//! most results match only in a comment (DEV-2291), or when nothing matches a
//! query with `OR` or `AND` between filters (DEV-2585) or parentheses around
//! them (DEV-2587).

use crate::api_types::TaskDTO;
use crate::cli::handlers::stats::common::scope_configs;
use crate::config::types::ResolvedConfig;
use crate::errors::{LoTaRError, LoTaRResult};
use crate::services::task_list::{self, TaskQuery, TaskQueryError, TaskQueryInput};
use crate::services::task_query::{SortKey, SortSpec};
use crate::storage::DeletionFilter;
use crate::storage::layout::ArchiveFilter;
use crate::storage::manager::Storage;
use crate::utils::search_syntax::{UnknownKey, empty_filters, has_parenthesized_filter, operator_between_filters, undeclared_fields, unknown_keys};
use crate::utils::text_search::{SearchQuery, Searchable};
use crate::workspace::TasksDirectoryResolver;
use jiff::Timestamp;
use std::collections::BTreeSet;

/// The hints for the query `text` of a listing in one workspace, from which
/// `query` was resolved. `on_error` gets the reason when a part of them could
/// not be worked out: the listing still stands.
pub fn workspace_hints(
    text: &str,
    nothing_found: bool,
    query: &TaskQuery,
    resolver: &TasksDirectoryResolver,
    on_error: impl FnOnce(&LoTaRError),
) -> Vec<String> {
    let scope = query.filter.project.as_deref();
    let find = |input: TaskQueryInput| {
        let input = TaskQueryInput { project: scope.map(str::to_string), ..input };
        let every = input.resolve(&query.config, &resolver.path).map_err(|err| err.cli_message())?;
        let tasks = task_list::run(&Storage::open_read_only(&resolver.path), &every, Timestamp::now());
        Ok(tasks.into_iter().map(|(_, task)| task).collect())
    };
    filter_hints(text, nothing_found, &[&query.config], || scope_configs(scope, resolver), find, on_error)
}

/// An error when `text` excludes a word that looks like a misspelled filter
/// or a filter without a value, in the cases where `lotar list` warns although
/// it found tickets: a change would reach the tickets meant to be left out
/// (DEV-2063). A query that found nothing is refused only for an excluded
/// filter without a value: tickets named beside it would still change
/// (DEV-2404). `on_error` as for [`workspace_hints`]: a hint that
/// can't be worked out refuses nothing.
pub fn refuse_misspelled(
    text: &str,
    nothing_found: bool,
    query: &TaskQuery,
    resolver: &TasksDirectoryResolver,
    on_error: impl FnOnce(&LoTaRError),
) -> Result<(), String> {
    if nothing_found && !empty_filters(text).iter().any(|filter| filter.excluded) {
        return Ok(());
    }
    let hints = workspace_hints(text, nothing_found, query, resolver, on_error);
    if hints.is_empty() {
        return Ok(());
    }
    Err(format!("{} No ticket was changed. To leave out tickets with that text, quote it after the minus: -\"key:value\".", hints.join(" ")))
}

/// IDs of the tickets the `query` of a REST or MCP call that changes tickets
/// selects. Refuses one that leaves nothing out because of a misspelled
/// filter (DEV-2068) or one without a value (DEV-2404).
pub fn select_ids(storage: &Storage, config: &ResolvedConfig, resolver: &TasksDirectoryResolver, text: &str) -> Result<Vec<String>, TaskQueryError> {
    let query = task_list::search_query(config, &resolver.path, text)?;
    let ids: Vec<String> = task_list::run_shared(storage, &query, Timestamp::now()).into_iter().map(|(id, _)| id).collect();
    refuse_misspelled(text, ids.is_empty(), &query, resolver, |_| {}).map_err(TaskQueryError::Invalid)?;
    Ok(ids)
}

/// The query [`AutomationService::run_manual`] makes of `text`. `None` when it
/// can't be resolved: the run fails with the reason.
///
/// [`AutomationService::run_manual`]: crate::services::automation_service::AutomationService::run_manual
pub fn run_query(text: &str, resolver: &TasksDirectoryResolver) -> Option<TaskQuery> {
    let config = crate::config::resolution::load_and_merge_configs(Some(&resolver.path)).ok()?;
    task_list::search_query(&config, &resolver.path, text).ok()
}

/// The tickets `named` plus those `query` selects, for release add, move and
/// remove over REST and MCP.
pub fn selected_tasks(
    storage: &Storage,
    config: &ResolvedConfig,
    resolver: &TasksDirectoryResolver,
    named: &[String],
    query: Option<&str>,
) -> Result<Vec<String>, TaskQueryError> {
    let mut selected = named.to_vec();
    if let Some(text) = query.filter(|text| !text.trim().is_empty()) {
        selected.extend(select_ids(storage, config, resolver, text)?);
    }
    selected.sort();
    selected.dedup();
    Ok(selected)
}

/// The hints for the query `text`: about every unknown filter after an empty
/// result, else about the excluded ones that look misspelled, which leave
/// nothing out. The same for filters without a value, for which the text alone
/// is enough. After an empty result also about parentheses around filters,
/// else about an `OR` or `AND` between them. `configs` are those the query was resolved with,
/// `project_configs` loads the ones of every listed project, `find` answers a
/// query over their tickets.
pub fn filter_hints(
    text: &str,
    nothing_found: bool,
    configs: &[&ResolvedConfig],
    project_configs: impl FnOnce() -> LoTaRResult<Vec<ResolvedConfig>>,
    find: impl FnOnce(TaskQueryInput) -> LoTaRResult<Vec<TaskDTO>>,
    on_error: impl FnOnce(&LoTaRError),
) -> Vec<String> {
    let mut hints: Vec<String> = unknown_keys(text, &declared_fields(configs))
        .iter()
        .filter(|unknown| is_worth_a_hint(unknown, nothing_found))
        .map(|unknown| format!("\"{}:\" is no filter, so it was searched as text. {}", unknown.key, filter_advice(unknown)))
        .collect();
    let empty = empty_filters(text).into_iter().filter(|filter| nothing_found || filter.excluded);
    hints.extend(empty.map(|filter| format!("\"{}:\" has no value, so it can't filter. Write the value right after the colon.", filter.key)));
    if nothing_found && has_parenthesized_filter(text) {
        hints.push(format!("{PARENTHESES_PROBLEM} {OPERATOR_ADVICE}"));
    } else if let Some(operator) = operator_between_filters(text).filter(|_| nothing_found) {
        hints.push(format!("\"{operator}\" between filters was searched as text. {OPERATOR_ADVICE}"));
    }
    match absent_fields(text, nothing_found, project_configs, find) {
        Ok(absent) => hints.extend(absent.iter().map(|unknown| format!("No ticket here has a field \"{}\". {}", unknown.key, filter_advice(unknown)))),
        Err(err) => on_error(&err),
    }
    hints
}

/// The keys of `key=value` words that no ticket has as a field (DEV-1957).
fn absent_fields(
    text: &str,
    nothing_found: bool,
    project_configs: impl FnOnce() -> LoTaRResult<Vec<ResolvedConfig>>,
    find: impl FnOnce(TaskQueryInput) -> LoTaRResult<Vec<TaskDTO>>,
) -> LoTaRResult<Vec<UnknownKey>> {
    // Without a candidate, no configuration or ticket is read.
    if !undeclared_fields(text, &[]).iter().any(|unknown| nothing_found || unknown.excluded) {
        return Ok(Vec::new());
    }
    let configs = project_configs()?;
    let mut absent = undeclared_fields(text, &declared_fields(&configs.iter().collect::<Vec<_>>()));
    absent.retain(|unknown| is_worth_a_hint(unknown, nothing_found));
    if !absent.is_empty() {
        // Deleted and archived tickets too: a field only they have isn't misspelled.
        let tasks = find(TaskQueryInput { deletion: DeletionFilter::All, archived: ArchiveFilter::All, ..TaskQueryInput::default() })?;
        let used: BTreeSet<String> = tasks.iter().flat_map(|task| task.custom_fields.keys()).map(|name| name.to_lowercase()).collect();
        absent.retain(|unknown| !used.contains(&unknown.key));
    }
    Ok(absent)
}

/// How to narrow a search whose results don't fit on a page and mostly match
/// only in a comment (DEV-2291). `by_relevance` is how the caller asks for the
/// best matches first; `None` when `sort` already does or there is nothing to say.
pub fn comment_matches_hint<'a>(
    tasks: impl ExactSizeIterator<Item = &'a TaskDTO>,
    page_size: usize,
    search: Option<&SearchQuery>,
    sort: &SortSpec,
    by_relevance: &str,
) -> Option<String> {
    let total = tasks.len();
    let search = search.filter(|search| search.searches_every_field())?;
    if total <= page_size || *sort == SortSpec::Builtin(SortKey::Relevance) {
        return None;
    }
    let only_comments = search.count_only_in_comments(&tasks.map(|task| task.search_document(&task.id)).collect::<Vec<_>>());
    (only_comments * 2 > total).then(|| {
        format!("{only_comments} of {total} match only in a comment. Leave those out with title: or desc:, or put the best matches first with {by_relevance}.")
    })
}

pub(super) const PARENTHESES_PROBLEM: &str = "Parentheses don't group filters: they are read as part of the words and values.";

/// What to write instead of parentheses around filters, or an `OR` or `AND` between them.
pub(super) const OPERATOR_ADVICE: &str = "Filters are combined already: a ticket must match them all. Write several values of one filter in one: tag:a,b.";

pub(super) fn declared_fields<'a>(configs: &[&'a ResolvedConfig]) -> Vec<&'a str> {
    configs.iter().flat_map(|config| &config.custom_fields.values).map(String::as_str).filter(|name| *name != "*").collect()
}

/// After an empty result every unknown key, else an excluded one that looks
/// misspelled, which leaves nothing out.
fn is_worth_a_hint(unknown: &UnknownKey, nothing_found: bool) -> bool {
    nothing_found || (unknown.excluded && unknown.closest.is_some())
}

pub(super) fn filter_advice(unknown: &UnknownKey) -> String {
    match &unknown.closest {
        Some(closest) => format!("Did you mean \"{closest}\"?"),
        None => "See the filters: lotar help list".to_string(),
    }
}
