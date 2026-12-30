use crate::api_types::TaskDTO;
use crate::cli::TaskSearchArgs;
use crate::cli::handlers::stats::common::scope_configs;
use crate::cli::handlers::task::all_repos::AllRepos;
use crate::cli::handlers::task::context::TaskCommandContext;
use crate::cli::handlers::{CommandHandler, custom_field_key};
use crate::cli::project::ProjectResolver;
use crate::config::types::ResolvedConfig;
use crate::errors::{LoTaRError, LoTaRResult};
use crate::services::filter_hints::{comment_matches_hint, filter_hints, workspace_hints};
use crate::services::task_list::{FieldSum, QueryFolder, TaskQueryInput, sum_field};
use crate::services::task_query::{SortSpec, TaskQueryOptions, parse_sort_by};
use crate::storage::DeletionFilter;
use crate::storage::layout::ArchiveFilter;
use crate::utils::project::{existing_project, find_project_here_or_nested};
use crate::utils::text_search::{SearchQuery, Searchable, TextMatches};
use crate::workspace::{TasksDirectoryResolver, TasksDirectorySource};
use jiff::Timestamp;

/// Handler for `lotar list`: maps the flags onto the shared task query
/// (DEV-230), then pages and prints the result.
pub struct SearchHandler;

impl CommandHandler for SearchHandler {
    type Args = TaskSearchArgs;
    type Result = LoTaRResult<()>;

    fn execute(mut args: Self::Args, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &crate::output::OutputRenderer) -> Self::Result {
        renderer.log_info("list: begin");
        if args.all_repos {
            return Self::list_all_repos(args, project, resolver, renderer);
        }
        // By its prefix: a name such as `API v2.0` is only known in the workspace that holds the project.
        let named = project.and_then(|name| find_project_here_or_nested(name, &resolver.path));
        let ctx = TaskCommandContext::for_reading(resolver, named.as_deref().or(project), None)?;
        let project_prefix = project.map(|name| existing_project(name, &resolver.path)).transpose()?;
        Self::settle_q_arguments(&mut args, || scope_configs(project_prefix.as_deref(), resolver))?;
        let mut input = Self::query_input(&args, project_prefix)?;
        input.require_project(&resolver.path)?;
        Self::sort_by_flag(&args, &mut input, &[&ctx.config])?;
        let folder = QueryFolder { root: resolver.path.clone(), config: ctx.config.clone(), project: input.project.clone() };
        let skipped = input.skip_unknown_values(&[folder]);
        // Enums and fields validate against the context's configuration (the
        // detected project's when there is one), as the CLI always has.
        let query = input.resolve(&ctx.config, resolver.path.as_path()).map_err(|e| e.cli_message())?;
        Self::check_sums(&mut args, || scope_configs(query.filter.project.as_deref(), resolver))?;
        if let Some(warning) = skipped {
            renderer.emit_warning(warning);
        }

        renderer.log_debug("list: executing search");
        let tasks = crate::services::task_list::run(&ctx.storage, &query, Timestamp::now());
        let rows: Vec<ListRow> = tasks.into_iter().map(|(id, task)| ListRow { repo: None, id, task }).collect();
        let find = |input: TaskQueryInput| -> LoTaRResult<Vec<ListRow>> {
            let query = input.resolve(&ctx.config, resolver.path.as_path()).map_err(|e| e.cli_message())?;
            let tasks = crate::services::task_list::run(&ctx.storage, &query, Timestamp::now());
            Ok(tasks.into_iter().map(|(id, task)| ListRow { repo: None, id, task }).collect())
        };
        Self::warn_missing_ids(query.options.search.as_ref(), &rows, renderer, find);
        let mut hints = Self::hints(&args, renderer, |text, on_error| workspace_hints(text, rows.is_empty(), &query, resolver, on_error));
        hints.extend(Self::comment_hint(&args, &rows, query.options.search.as_ref(), &query.options.sort));
        Self::print_page(&args, project, resolver, renderer, Listing { rows, hints, search: query.options.search, warnings: None })
    }
}

/// A listed task, with its repo when several are listed.
struct ListRow {
    repo: Option<String>,
    id: String,
    task: TaskDTO,
}

/// What a listing found.
struct Listing {
    /// Every matching task, in order.
    rows: Vec<ListRow>,
    hints: Vec<String>,
    /// The search text of the query.
    search: Option<SearchQuery>,
    /// Of a listing over every repo.
    warnings: Option<Vec<String>>,
}

/// What a listing adds to its page of tasks.
struct Extras {
    /// With `--matches`: the search whose matches each task shows (DEV-2354).
    matches_of: Option<SearchQuery>,
    sums: Vec<FieldSum>,
    /// Of a listing over every repo, a field of its JSON.
    warnings: Option<Vec<String>>,
    /// After an empty result: the command that finds any of the words (DEV-1584).
    any_word: Option<String>,
    /// The listed tasks folder when it holds no project (DEV-2204).
    without_project: Option<std::path::PathBuf>,
}

/// Whether the folder exists and neither it nor a workspace nested next to it, whose tickets listings hold too, has a
/// project.
fn holds_no_project(tasks_dir: &std::path::Path) -> bool {
    tasks_dir.is_dir() && crate::utils::project::workspace_prefixes(tasks_dir).is_empty()
}

impl SearchHandler {
    /// `--all-repos`: this folder and every registered repo as one list.
    fn list_all_repos(
        mut args: TaskSearchArgs,
        project: Option<&str>,
        resolver: &TasksDirectoryResolver,
        renderer: &crate::output::OutputRenderer,
    ) -> LoTaRResult<()> {
        if project.is_some_and(|name| !AllRepos::names_project(resolver, name)) {
            // Refuses a malformed name, as without the flag.
            ProjectResolver::new(resolver)?.resolve_project("", project)?;
        }
        Self::settle_q_arguments(&mut args, || AllRepos::open(resolver, project)?.project_configs())?;
        let mut input = Self::query_input(&args, project.map(str::to_string))?;
        let wanted = input.project.take().map(|name| name.trim().to_string()).filter(|name| !name.is_empty());
        let mut repos = AllRepos::open(resolver, wanted.as_deref())?;
        // Before the query, whose error may come from a repo left out.
        if !matches!(renderer.format, crate::output::OutputFormat::Json) {
            for warning in &repos.warnings {
                renderer.emit_warning(warning);
            }
        }
        Self::sort_by_flag(&args, &mut input, &repos.configs())?;
        Self::check_sums(&mut args, || repos.project_configs())?;
        let skipped = repos.skip_unknown_values(&mut input);
        let rows_of = |repos: &AllRepos, input: &TaskQueryInput| -> LoTaRResult<Vec<ListRow>> {
            Ok(repos.run(input)?.into_iter().map(|found| ListRow { repo: Some(found.repo), id: found.id, task: found.task }).collect())
        };
        let rows = rows_of(&repos, &input)?;
        if let Some(warning) = skipped {
            renderer.emit_warning(warning);
        }
        let search = input.text.as_deref().map(SearchQuery::parse);
        // Every repo again, also those a `project` filter left out.
        Self::warn_missing_ids(search.as_ref(), &rows, renderer, |input| rows_of(&AllRepos::open(resolver, None)?, &input));
        let mut hints = Self::hints(&args, renderer, |text, on_error| {
            let find = |input| Ok(rows_of(&repos, &input)?.into_iter().map(|row| row.task).collect());
            filter_hints(text, rows.is_empty(), &repos.configs(), || repos.project_configs(), find, on_error)
        });
        let sort = input.sort_by.as_deref().and_then(|key| parse_sort_by(key).ok()).unwrap_or_else(|| TaskQueryOptions::default().sort);
        hints.extend(Self::comment_hint(&args, &rows, search.as_ref(), &sort));
        let warnings = std::mem::take(&mut repos.warnings);
        Self::print_page(&args, project, resolver, renderer, Listing { rows, hints, search, warnings: Some(warnings) })
    }

    /// Name the IDs of an `id:A,B` list that no task has (DEV-1627). `find`
    /// answers a query over every task, so one that another filter leaves
    /// out, also a deleted or archived one, isn't called missing. When it
    /// fails, as on a broken config of another repo, the listing still stands.
    fn warn_missing_ids(
        search: Option<&SearchQuery>,
        rows: &[ListRow],
        renderer: &crate::output::OutputRenderer,
        find: impl FnOnce(TaskQueryInput) -> LoTaRResult<Vec<ListRow>>,
    ) {
        let not_in = |ids: &[String], rows: &[ListRow]| -> Vec<String> {
            let has = |id: &String| {
                let query = SearchQuery::parse(id);
                rows.iter().any(|row| query.is_exact_id(&row.task.search_document(&row.id)))
            };
            ids.iter().filter(|id| !has(id)).cloned().collect()
        };
        let unlisted = not_in(search.map_or(&[], SearchQuery::listed_ids), rows);
        if unlisted.is_empty() {
            return;
        }
        let anywhere = TaskQueryInput {
            text: Some(format!("id:{}", unlisted.join(","))),
            deletion: DeletionFilter::All,
            archived: ArchiveFilter::All,
            ..TaskQueryInput::default()
        };
        let found = match find(anywhere) {
            Ok(found) => found,
            Err(err) => return renderer.log_debug(format_args!("list: could not check the listed IDs: {err}")),
        };
        let missing = not_in(&unlisted, &found);
        if !missing.is_empty() {
            renderer.emit_warning(format_args!("No task with this ID: {}", missing.join(", ")));
        }
    }

    fn print_page(
        args: &TaskSearchArgs,
        project: Option<&str>,
        resolver: &TasksDirectoryResolver,
        renderer: &crate::output::OutputRenderer,
        listing: Listing,
    ) -> LoTaRResult<()> {
        let Listing { rows, hints, search, warnings } = listing;
        let total_matching = rows.len();
        // Totals over every matching task, not just this page (DEV-13).
        let tasks: Vec<&TaskDTO> = rows.iter().map(|row| &row.task).collect();
        let sums = args.sum.iter().map(|field| sum_field(&tasks, field)).collect::<Result<Vec<_>, _>>()?;
        let (offset, limit) = Self::resolve_pagination(args)?;
        let (start, end) = crate::utils::pagination::slice_bounds(total_matching, offset, limit);
        let page = rows.into_iter().skip(start).take(end - start).collect();
        let without_project = (total_matching == 0 && warnings.is_none() && holds_no_project(&resolver.path)).then(|| resolver.path.clone());
        let any_word =
            if total_matching == 0 && hints.is_empty() && without_project.is_none() { Self::any_word_command(args, project, resolver) } else { None };
        let matches_of = args.matches.then(|| search.unwrap_or_default());
        let no_matches = matches_of.as_ref().is_some_and(|search| !search.has_excerpts());
        let extras = Extras { matches_of, sums, warnings, any_word, without_project };
        Self::render_results(renderer, page, total_matching, offset, limit, args.details, &extras);
        if no_matches {
            renderer.emit_warning("--matches has no text to show: the query has no search words for a description, acceptance criteria, reference or comment.");
        }
        for hint in hints {
            renderer.emit_warning(hint);
        }
        Ok(())
    }

    /// The hints about misspelled filters in the query (DEV-1644, DEV-1957),
    /// which `work_out` makes from its text and a reader for its error. None in JSON.
    fn hints(args: &TaskSearchArgs, renderer: &crate::output::OutputRenderer, work_out: impl FnOnce(&str, &dyn Fn(&LoTaRError)) -> Vec<String>) -> Vec<String> {
        if matches!(renderer.format, crate::output::OutputFormat::Json) {
            return Vec::new();
        }
        work_out(&Self::query_text(args), &|err| renderer.log_debug(format_args!("list: could not check the fields of the query: {err}")))
    }

    /// What to say when most results match only in a comment (DEV-2291), also in JSON.
    fn comment_hint(args: &TaskSearchArgs, rows: &[ListRow], search: Option<&SearchQuery>, sort: &SortSpec) -> Option<String> {
        comment_matches_hint(rows.iter().map(|row| &row.task), args.page_size, search, sort, "--sort-by relevance")
    }

    /// The shared query input: the value flags, then the search text in the
    /// web search-box syntax (DEV-231), which adds to list filters and wins
    /// for single values.
    fn query_input(args: &TaskSearchArgs, project: Option<String>) -> LoTaRResult<TaskQueryInput> {
        // Comma lists, as in the query. A blank flag stays, to be refused.
        let list = |values: &[String]| -> Vec<String> {
            let parts = |value: &String| -> Vec<String> {
                let parts: Vec<String> = value.split(',').map(str::trim).filter(|part| !part.is_empty()).map(str::to_string).collect();
                if parts.is_empty() { vec![value.clone()] } else { parts }
            };
            values.iter().flat_map(parts).collect()
        };
        let csv = |values: &[String]| (!values.is_empty()).then(|| values.join(","));
        let mut input = TaskQueryInput {
            project,
            status: list(&args.status),
            priority: list(&args.priority),
            task_type: list(&args.task_type),
            tags: args.tag.clone(),
            sprints: args.sprint.clone(),
            assignee: args.assignee.clone(),
            deletion: if args.deleted {
                DeletionFilter::Deleted
            } else if args.include_deleted {
                DeletionFilter::All
            } else {
                DeletionFilter::Active
            },
            due: args.due.clone(),
            due_within: args.due_within.map(|days| days.to_string()),
            recent: args.recent.clone(),
            needs: csv(&args.needs),
            has: csv(&args.has),
            effort_min: args.effort_min.clone(),
            effort_max: args.effort_max.clone(),
            ..TaskQueryInput::default()
        };
        let search = crate::utils::search_syntax::parse(&Self::query_text(args));
        input.add_search(&search).map_err(|e| e.to_string())?;
        if input.order.is_none() {
            input.order = Some(Self::order(args.reverse).to_string());
        }
        Ok(input)
    }

    /// Apply `--sort-by`, checked against the listed folders' configurations;
    /// `sort_by=` in the query wins.
    fn sort_by_flag(args: &TaskSearchArgs, input: &mut TaskQueryInput, configs: &[&ResolvedConfig]) -> LoTaRResult<()> {
        if let Some(key) = args.sort_by.as_deref() {
            let key = Self::sort_key(key, configs)?;
            input.sort_by.get_or_insert(key);
        }
        Ok(())
    }

    /// Name the custom fields of `--sum` as `field:<name>`. A bare name must
    /// be declared in one of the listed projects, whose configurations
    /// `configs` loads; any other is an error, not a total of 0 (DEV-1658).
    fn check_sums(args: &mut TaskSearchArgs, configs: impl FnOnce() -> LoTaRResult<Vec<ResolvedConfig>>) -> LoTaRResult<()> {
        // `sum_field` takes `effort` and refuses the other builtin fields.
        let mut custom = args.sum.iter_mut().filter(|field| crate::utils::fields::is_reserved_field(field.trim()).is_none()).peekable();
        if custom.peek().is_none() {
            return Ok(());
        }
        let configs = configs()?;
        let configs: Vec<&ResolvedConfig> = configs.iter().collect();
        for field in custom {
            *field = custom_field_key("--sum", field, &configs)?;
        }
        Ok(())
    }

    /// Read `-quarter=Q1 merge` as an excluded filter when one of the listed
    /// projects, whose configurations `configs` loads, declares the custom
    /// field `quarter`, else as `-q` with its query (DEV-1699).
    fn settle_q_arguments(args: &mut TaskSearchArgs, configs: impl FnOnce() -> LoTaRResult<Vec<ResolvedConfig>>) -> LoTaRResult<()> {
        if args.q_arguments.is_empty() {
            return Ok(());
        }
        let configs = configs()?;
        for argument in std::mem::take(&mut args.q_arguments) {
            let is_declared = |key: &str| configs.iter().any(|config| crate::utils::custom_fields::declared_name(key, config).is_some());
            if crate::cli::preprocess::q_field_key(&argument).is_some_and(is_declared) {
                args.query_terms.push(argument);
            } else {
                args.search.push(argument.strip_prefix("-q").unwrap_or(&argument).to_string());
            }
        }
        Ok(())
    }

    /// The whole query as typed: the words, excluded filters and `--search`.
    fn query_text(args: &TaskSearchArgs) -> String {
        let terms: Vec<&str> = args.query.iter().chain(&args.query_terms).chain(&args.search).map(String::as_str).collect();
        terms.join(" ")
    }

    /// The command that finds tickets with any of the query's words, with the
    /// same filters, project and workspace (DEV-1584). `None` when the query
    /// is not two or more plain words.
    fn any_word_command(args: &TaskSearchArgs, project: Option<&str>, resolver: &TasksDirectoryResolver) -> Option<String> {
        use crate::cli::separator::{has_list_option, shell_word};
        // The warning about options after `--` names the command then (DEV-1811).
        if has_list_option(&args.query) {
            return None;
        }
        let query = crate::utils::search_syntax::any_word_query(&Self::query_text(args))?;
        let mut command = format!("lotar list {}", shell_word(&query));
        let mut flag = |name: &str, value: &str| {
            command.push_str(&format!(" {name} {}", shell_word(value)));
        };
        let lists = [
            ("--status", &args.status),
            ("--priority", &args.priority),
            ("--type", &args.task_type),
            ("--tag", &args.tag),
            ("--needs", &args.needs),
            ("--has", &args.has),
        ];
        for (name, values) in lists {
            for value in values {
                flag(name, value);
            }
        }
        for sprint in &args.sprint {
            flag("--sprint", &sprint.to_string());
        }
        let singles = [
            ("--assignee", args.assignee.as_deref()),
            ("--due", args.due.as_deref()),
            ("--due-within", args.due_within.map(|days| days.to_string()).as_deref()),
            ("--recent", args.recent.as_deref()),
            ("--effort-min", args.effort_min.as_deref()),
            ("--effort-max", args.effort_max.as_deref()),
            ("--project", project),
        ]
        .map(|(name, value)| (name, value.map(str::to_string)));
        for (name, value) in singles {
            if let Some(value) = value {
                flag(name, &value);
            }
        }
        // A folder from `LOTAR_TASKS_DIR` or found from here is found again.
        let from_env = std::env::var_os("LOTAR_TASKS_DIR").is_some_and(|dir| resolver.path.as_os_str() == dir);
        if matches!(resolver.source, TasksDirectorySource::CommandLineFlag) && !from_env {
            flag("--tasks-dir", &resolver.path.display().to_string());
        }
        if args.all_repos {
            command.push_str(" --all-repos");
        }
        if args.deleted {
            command.push_str(" --deleted");
        } else if args.include_deleted {
            command.push_str(" --include-deleted");
        }
        Some(command)
    }

    /// `--sort-by` for the shared query. The CLI also accepts a bare declared
    /// (or wildcard) custom field name; any other unknown key is an error.
    fn sort_key(sort_key: &str, configs: &[&ResolvedConfig]) -> LoTaRResult<String> {
        if crate::services::task_query::parse_sort_by(sort_key).is_ok() {
            return Ok(sort_key.to_string());
        }
        crate::cli::handlers::custom_field_key("--sort-by", sort_key, configs)
    }

    /// Order when `order=` is not given: descending (newest first, best
    /// match first), as in the web UI and the API; `--reverse` lists
    /// ascending (DEV-234).
    fn order(reverse: bool) -> &'static str {
        if reverse { "asc" } else { "desc" }
    }

    fn resolve_pagination(args: &TaskSearchArgs) -> LoTaRResult<(usize, usize)> {
        let page_size = args.page_size;
        let offset = if let Some(page) = args.page {
            let page_index = page.checked_sub(1).ok_or_else(|| "--page must be >= 1".to_string())?;
            page_index.checked_mul(page_size).ok_or_else(|| "--page is too large".to_string())?
        } else {
            args.offset.unwrap_or(0)
        };

        Ok((offset, page_size))
    }

    fn render_results(
        renderer: &crate::output::OutputRenderer,
        tasks: Vec<ListRow>,
        total_matching: usize,
        offset: usize,
        limit: usize,
        show_details: bool,
        extras: &Extras,
    ) {
        let with_extras = |mut value: serde_json::Value| {
            if !extras.sums.is_empty() {
                value["sums"] = serde_json::json!(extras.sums);
            }
            if let Some(warnings) = &extras.warnings {
                value["warnings"] = serde_json::json!(warnings);
            }
            value.to_string()
        };
        let print_sums = || {
            for sum in &extras.sums {
                renderer.emit_raw_stdout(format_args!("  {}", sum.describe()));
            }
        };
        if tasks.is_empty() {
            renderer.log_info("list: no results");
            let no_project = extras.without_project.as_ref().map(|folder| format!("No tasks found: {} holds no project.", folder.display()));
            let current_page = offset.checked_div(limit).map(|q| q + 1).unwrap_or(1);
            let total_pages = if limit == 0 { 1 } else { total_matching.div_ceil(limit).max(1) };
            match renderer.format {
                crate::output::OutputFormat::Json => {
                    renderer.emit_raw_stdout(with_extras(serde_json::json!({
                            "status": "success",
                            "message": if total_matching == 0 {
                                no_project.unwrap_or_else(|| "No tasks found".to_string())
                            } else {
                                format!(
                                    "Found {} task(s) matching filters, showing 0 (offset {}, limit {})",
                                    total_matching, offset, limit
                                )
                            },
                            "tasks": [],
                            "total": total_matching,
                            "limit": limit,
                            "offset": offset,
                            "page": current_page,
                            "total_pages": total_pages,
                            "has_more": false,
                            "has_previous": offset > 0,
                            "next_offset": serde_json::Value::Null,
                            "next_page": serde_json::Value::Null,
                    })));
                }
                _ => {
                    if total_matching == 0 {
                        renderer.emit_warning(no_project.as_deref().unwrap_or("No tasks found matching the search criteria."));
                        if let Some(command) = &extras.any_word {
                            renderer.emit_warning(format_args!("Every word must match; for any of them: {command}"));
                        }
                    } else {
                        renderer.emit_warning(format_args!("No tasks on this page (offset {}, limit {}, total {}).", offset, limit, total_matching));
                        renderer.emit_raw_stdout("  Try --page 1 or --offset 0 to return to the first page, or increase --page-size.".to_string());
                    }
                    print_sums();
                }
            }
            return;
        }

        renderer.log_info(format_args!("list: {} result(s)", tasks.len()));

        let display_tasks: Vec<crate::output::TaskDisplayInfo> = tasks
            .into_iter()
            .map(|ListRow { repo, id, task }| {
                let project = crate::storage::TaskId::parse(&id).ok().map(|parsed| parsed.project);
                let matches = extras.matches_of.as_ref().map(|search| search.matches_in(&task.search_document(&id)));

                crate::output::TaskDisplayInfo {
                    id,
                    repo,
                    url: task.url,
                    title: task.title,
                    status: task.status.to_string(),
                    priority: task.priority.to_string(),
                    task_type: task.task_type.to_string(),
                    description: task.description,
                    assignee: task.assignee,
                    project,
                    due_date: task.due_date,
                    effort: task.effort,
                    tags: task.tags,
                    created: task.created,
                    modified: task.modified,
                    deleted_at: task.deleted_at,
                    archived: task.archived,
                    custom_fields: task.custom_fields,
                    child_progress: task.child_progress,
                    matches,
                }
            })
            .collect();

        let shown = display_tasks.len();
        let start = if shown == 0 { 0 } else { offset + 1 };
        let end = offset + shown;
        let has_more = end < total_matching;
        let has_previous = offset > 0;
        let current_page = offset.checked_div(limit).map(|q| q + 1).unwrap_or(1);
        let total_pages = if limit == 0 { 1 } else { total_matching.div_ceil(limit).max(1) };
        let next_offset = if has_more { Some(end) } else { None };
        let next_page = if has_more { Some(current_page + 1) } else { None };

        match renderer.format {
            crate::output::OutputFormat::Json => {
                renderer.emit_raw_stdout(with_extras(serde_json::json!({
                        "status": "success",
                        "message": format!("Found {} task(s)", display_tasks.len()),
                        "tasks": display_tasks,
                        "total": total_matching,
                        "limit": limit,
                        "offset": offset,
                        "page": current_page,
                        "total_pages": total_pages,
                        "has_more": has_more,
                        "has_previous": has_previous,
                        "next_offset": next_offset,
                        "next_page": next_page,
                })));
            }
            _ => {
                renderer.emit_success(format_args!("Found {} task(s):", display_tasks.len()));
                renderer.emit_raw_stdout(format_args!(
                    "  (showing {}–{} of {}, page {} of {}, offset {}, page-size {})",
                    start, end, total_matching, current_page, total_pages, offset, limit
                ));
                for task in display_tasks {
                    let assignee = task.assignee.as_deref().unwrap_or("unassigned");
                    let mut line =
                        format!("  {} - {} [{}] ({}) | type: {} | assignee: {}", task.id, task.title, task.status, task.priority, task.task_type, assignee);

                    if let Some(repo) = task.repo.as_deref() {
                        line.push_str(&format!(" | repo: {}", repo));
                    }

                    if let Some(due_date) = task.due_date.as_deref() {
                        line.push_str(&format!(" | due: {}", due_date));
                    }

                    if let Some(effort) = task.effort.as_deref() {
                        line.push_str(&format!(" | effort: {}", effort));
                    }

                    if let Some(progress) = &task.child_progress {
                        line.push_str(&format!(" | children: {}/{} done", progress.done, progress.total));
                    }

                    // Lifecycle marker for mixed views: the stored title is
                    // never rewritten; tombstones carry their timestamp.
                    if let Some(deleted_at) = task.deleted_at.as_deref() {
                        line.push_str(&format!(" | deleted: {}", deleted_at));
                    }
                    if task.archived {
                        line.push_str(" | archived");
                    }

                    renderer.emit_raw_stdout(line);

                    if show_details
                        && let Some(description) = &task.description
                        && !description.is_empty()
                    {
                        renderer.emit_raw_stdout(format_args!("    {}", description));
                    }

                    if let Some(TextMatches { matches, omitted }) = &task.matches {
                        for found in matches {
                            let number = found.comment.map(|number| format!(" #{number}")).unwrap_or_default();
                            renderer.emit_raw_stdout(format_args!("    {}{number}: {}", found.field.replace('_', " "), found.excerpt));
                        }
                        if *omitted > 0 {
                            renderer.emit_raw_stdout(format_args!("    … {omitted} more excerpt(s) not shown"));
                        }
                    }
                }

                if has_more {
                    let remaining = total_matching - end;
                    renderer.emit_raw_stdout(format_args!(
                        "  … {} more task(s) not shown. Use --page {} (or --offset {}) to see the next page, or --page-size <N> to change page size.",
                        remaining,
                        current_page + 1,
                        end
                    ));
                } else if has_previous {
                    renderer.emit_raw_stdout("  (end of results — use --page 1 or --offset 0 to return to the first page)".to_string());
                }
                print_sums();
            }
        }
    }
}
