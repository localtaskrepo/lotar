use std::borrow::Cow;

/// Index of the command word: the first token after the global options
/// (`-p X`, `--format json`, `--config K=V`, `-v`, ...). `help` and
/// `version` are only requests in this position, never as values such as
/// `lotar add version` or `comment -m help` (DEV-281).
pub fn command_index(raw_args: &[String]) -> Option<usize> {
    let mut idx = 1;
    while idx < raw_args.len() {
        let token = raw_args[idx].as_str();
        match token {
            "-p" | "--project" | "-f" | "--format" | "-l" | "--log-level" | "--tasks-dir" | "--config" => idx += 2,
            "-v" | "--verbose" | "--force-archived" => idx += 1,
            "--" => return None,
            _ if token.starts_with("--") && token.contains('=') => idx += 1,
            _ if (token.starts_with("-f") || token.starts_with("-l") || token.starts_with("-p")) && token.len() > 2 => idx += 1,
            _ => return Some(idx),
        }
    }
    None
}

/// Rewrite CLI arguments to support additional convenience forms.
///
/// Steps:
/// 1. Hoist global flags (`--format`, `--tasks-dir`, `--log-level`, `--verbose`)
///    so they can appear after subcommands.
/// 2. Normalize the `serve` subcommand so positional ports and `-p` map to
///    the canonical `--port` option Clap expects.
/// 3. Route excluded filters in a `list`/`backlog` query (`-status:done`)
///    to the query instead of letting Clap read them as short flags.
///
/// Before that, a title or comment that starts with a dash moves behind `--`,
/// and a due date such as `-1d` or a value such as `--notes "- first"` to where
/// Clap reads it as the value.
pub fn normalize_args(raw_args: &[String]) -> Result<Vec<String>, String> {
    let routed = super::dash_text::route_negative_due(super::dash_text::route_dash_text(raw_args)?);
    let hoisted = hoist_global_flags(&super::dash_text::route_dash_values(routed))?;
    let serve = normalize_serve_args(&hoisted)?;
    Ok(route_query_exclusions(&serve))
}

/// `-status:done` after `lotar list` would reach Clap as `-s tatus:done`.
/// Pass arguments that start with such an excluded filter (DEV-5), alone or
/// with more of the query after it (DEV-1676), to the query through the
/// hidden `--query-term` option.
fn route_query_exclusions(args: &[String]) -> Vec<String> {
    let Some(query_start) = query_start(args) else {
        return args.to_vec();
    };
    // The backlog commands have no `-q`.
    let has_q_flag = args[query_start - 1] != "backlog";
    let mut out = args[..query_start].to_vec();
    let mut after_separator = false;
    for (idx, arg) in args.iter().enumerate().skip(query_start) {
        after_separator |= arg == "--";
        if !after_separator && !takes_query_value(&args[idx - 1]) {
            if has_q_flag && q_field_key(arg).is_some() {
                out.push("--q-argument".to_string());
            } else if starts_with_exclusion(arg) {
                out.push("--query-term".to_string());
            }
        }
        out.push(arg.clone());
    }
    out
}

/// Index of the first argument after a command that takes a query:
/// `list`, `task list`, `sprint backlog` or `release backlog`.
pub(super) fn query_start(args: &[String]) -> Option<usize> {
    let command = command_index(args)?;
    let subcommand = || command_index(&args[command..]).map(|offset| command + offset);
    let last = match args[command].as_str() {
        "list" | "ls" => command,
        "task" | "tasks" => subcommand().filter(|&idx| args[idx] == "list")?,
        "sprint" | "release" => subcommand().filter(|&idx| args[idx] == "backlog")?,
        _ => return None,
    };
    Some(last + 1)
}

/// The key of an argument such as `-quarter=Q1 merge`, which excludes a field
/// `quarter` or is `-q` with the query `uarter=Q1 merge`. The declared custom
/// fields decide, so `lotar list` does, once it has the config (DEV-1699).
pub(crate) fn q_field_key(arg: &str) -> Option<&str> {
    let key = arg.strip_prefix('-').filter(|key| key.starts_with('q') && key.trim_end().contains(char::is_whitespace))?;
    let key = &key[..key.find(['=', ':', '<', '>'])?];
    (key.len() > 1 && !key.contains(char::is_whitespace)).then_some(key)
}

/// `--search -status:done` keeps its value: the option takes the query. So
/// does `-q`, also behind flags without a value (`-Rq`).
fn takes_query_value(option: &str) -> bool {
    option == "--search"
        || option.strip_prefix('-').and_then(|flags| flags.strip_suffix('q')).is_some_and(|flags| flags.chars().all(|c| matches!(c, 'R' | 'v')))
}

/// Whether the first term of `arg` is an excluded filter (`-status:done`) or
/// field term (`-id:DEV-1`) with a key of two or more characters, so short
/// flags such as `-s Todo`, `-s=Todo` or `-sTodo` keep working.
pub(super) fn starts_with_exclusion(arg: &str) -> bool {
    if !arg.starts_with('-') || arg.starts_with("--") {
        return false;
    }
    let has_more = arg.trim_end().contains(char::is_whitespace);
    // The first term ends at the first space outside its quotes: before that
    // the parser reports an unmatched quote.
    let ends = arg.char_indices().filter(|(_, c)| c.is_whitespace()).map(|(idx, _)| idx).chain([arg.len()]);
    let first = ends.map(|end| (&arg[..end], crate::utils::search_syntax::parse(&arg[..end]))).find(|(_, parsed)| parsed.errors.is_empty());
    let Some((term, parsed)) = first else {
        // The query's own error says which values `-mine:maybe` can have.
        return crate::utils::search_syntax::is_flag_term(&arg[1..]);
    };
    if parsed.filters.is_empty() {
        // `-id:DEV-1` and `-title:draft` are search text, not filters (DEV-1627).
        return crate::utils::text_search::SearchQuery::parse(&parsed.text).is_excluded_field_term() || (has_more && is_unknown_key_term(term));
    }
    // `-mine:no` is the filter `mine`, without a minus.
    parsed.text.is_empty() && parsed.filters.keys().any(|key| key.strip_prefix('-').unwrap_or(key).chars().count() >= 2)
}

/// `-effort:1h`: no filter, but no short flag of `list` either, so with more
/// text after it, it is search text. Alone it stays Clap's error, which tells
/// more than a list that leaves nothing out.
fn is_unknown_key_term(term: &str) -> bool {
    let Some((key, value)) = term[1..].split_once(':') else {
        return false;
    };
    let is_key = key.chars().count() >= 2 && key.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'));
    is_key && !value.is_empty() && !key.starts_with(is_list_flag)
}

/// Whether `-<flag>` is a short flag of `lotar list`, global ones included.
fn is_list_flag(flag: char) -> bool {
    let cli = <crate::cli::Cli as clap::CommandFactory>::command();
    let list = cli.find_subcommand("list");
    flag == 'h' || cli.get_arguments().chain(list.into_iter().flat_map(|list| list.get_arguments())).any(|arg| arg.get_short() == Some(flag))
}

fn hoist_global_flags(raw_args: &[String]) -> Result<Vec<String>, String> {
    if raw_args.len() <= 1 {
        return Ok(raw_args.to_vec());
    }

    let mut hoisted: Vec<String> = Vec::new();
    let mut remainder: Vec<String> = Vec::with_capacity(raw_args.len());
    remainder.push(raw_args[0].clone());

    let mut idx = 1;
    while idx < raw_args.len() {
        let token = &raw_args[idx];

        if token == "--" {
            remainder.extend_from_slice(&raw_args[idx..]);
            break;
        }

        if let Some((consumed, produced)) = try_hoist_global_flag(raw_args, idx)? {
            hoisted.extend(produced);
            idx += consumed;
            continue;
        }

        remainder.push(token.clone());
        idx += 1;
    }

    if hoisted.is_empty() {
        return Ok(raw_args.to_vec());
    }

    let mut normalized = Vec::with_capacity(raw_args.len() + hoisted.len());
    normalized.push(raw_args[0].clone());
    normalized.extend(hoisted);
    normalized.extend(remainder.into_iter().skip(1));
    Ok(normalized)
}

fn try_hoist_global_flag(args: &[String], idx: usize) -> Result<Option<(usize, Vec<String>)>, String> {
    let token = &args[idx];

    // `serve --project` stays with `serve`, whose own `--project` refuses it (DEV-1181).
    if (token == "--project" || token.starts_with("--project=")) && find_serve_index(args).is_some_and(|serve| serve < idx) {
        return Ok(None);
    }

    match token.as_str() {
        "--format" => {
            let value = args.get(idx + 1).ok_or_else(|| "Option '--format' requires a value".to_string())?.clone();
            return Ok(Some((2, vec!["--format".to_string(), value])));
        }
        "--log-level" => {
            let value = args.get(idx + 1).ok_or_else(|| "Option '--log-level' requires a value".to_string())?.clone();
            return Ok(Some((2, vec!["--log-level".to_string(), value])));
        }
        "--tasks-dir" => {
            let value = args.get(idx + 1).ok_or_else(|| "Option '--tasks-dir' requires a value".to_string())?.clone();
            return Ok(Some((2, vec!["--tasks-dir".to_string(), value])));
        }
        "--verbose" => {
            return Ok(Some((1, vec!["--verbose".to_string()])));
        }
        "--project" => {
            let value = args.get(idx + 1).ok_or_else(|| "Option '--project' requires a value".to_string())?.clone();
            return Ok(Some((2, vec!["--project".to_string(), value])));
        }
        _ => {}
    }

    if token.starts_with("--format=") || token.starts_with("--log-level=") || token.starts_with("--tasks-dir=") || token.starts_with("--project=") {
        return Ok(Some((1, vec![token.clone()])));
    }

    if token == "-f" {
        let value = args.get(idx + 1).ok_or_else(|| "Option '-f' requires a value".to_string())?.clone();
        return Ok(Some((2, vec!["--format".to_string(), value])));
    }

    // `-field:area=billing` is an excluded filter (DEV-5), not `-f ield...`.
    if starts_with_exclusion(token) {
        return Ok(None);
    }
    // `-fjson` is the format flag; `-fix: flaky test` (a title, comment or
    // option value) is not, so only real formats are hoisted (DEV-281).
    if token.starts_with("-f") && token.len() > 2 && crate::output::parse_output_format(&token[2..]).is_ok() {
        return Ok(Some((1, vec![format!("--format={}", &token[2..])])));
    }

    if token == "-l" {
        let value = args.get(idx + 1).ok_or_else(|| "Option '-l' requires a value".to_string())?.clone();
        return Ok(Some((2, vec!["--log-level".to_string(), value])));
    }

    if token.starts_with("-l") && token.len() > 2 && is_log_level(&token[2..]) {
        return Ok(Some((1, vec![format!("--log-level={}", &token[2..])])));
    }

    if token == "-v" {
        return Ok(Some((1, vec!["-v".to_string()])));
    }

    // `-p` is NOT hoisted here because the short form is ambiguous with
    // `serve -p <port>` which `normalize_serve_args` handles separately.

    Ok(None)
}

pub(super) fn is_log_level(value: &str) -> bool {
    value.to_ascii_lowercase().parse::<crate::output::LogLevel>().is_ok()
}

/// Options of `serve` (and globals given after it) that take the next token as their value.
const SERVE_VALUE_OPTIONS: &[&str] =
    &["--host", "--allow-host", "--web-ui-path", "--tasks-dir", "--config", "--format", "--log-level", "--project", "-f", "-l"];

fn normalize_serve_args(raw_args: &[String]) -> Result<Vec<String>, String> {
    let Some(serve_idx) = find_serve_index(raw_args) else {
        return Ok(raw_args.to_vec());
    };

    let mut normalized = Vec::with_capacity(raw_args.len() + 2);
    normalized.extend(raw_args[..=serve_idx].iter().cloned());

    let mut i = serve_idx + 1;
    let mut port_seen = false;
    let mut pending_value: Option<Cow<'static, str>> = None;

    while i < raw_args.len() {
        let token = &raw_args[i];

        if pending_value.take().is_some() {
            normalized.push(token.clone());
            i += 1;
            continue;
        }

        if token == "--" {
            normalized.push(token.clone());
            i += 1;
            continue;
        }

        // Explicit long forms for port (always handled, even if previously seen)
        if token == "--port" {
            normalized.push(token.clone());
            pending_value = Some(Cow::Borrowed("--port"));
            port_seen = true;
            i += 1;
            continue;
        }
        if token.starts_with("--port=") {
            normalized.push(token.clone());
            port_seen = true;
            i += 1;
            continue;
        }

        // Short alias (-p, -pXXXX)
        if token == "-p" {
            normalized.push("--port".to_string());
            pending_value = Some(Cow::Borrowed("--port"));
            port_seen = true;
            i += 1;
            continue;
        }
        if token.starts_with("-p") && token.len() > 2 {
            normalized.push(format!("--port={}", &token[2..]));
            port_seen = true;
            i += 1;
            continue;
        }

        // First bare positional after `serve` is treated as port
        if !port_seen && !token.starts_with('-') {
            normalized.push("--port".to_string());
            normalized.push(token.clone());
            port_seen = true;
            i += 1;
            continue;
        }

        // Options that require a value (without =): their value is not the port
        if let Some(name) = SERVE_VALUE_OPTIONS.iter().find(|name| **name == token) {
            pending_value = Some(Cow::Borrowed(name));
        }
        normalized.push(token.clone());
        i += 1;
    }

    if let Some(name) = pending_value {
        return Err(format!("Option '{}' requires a value", name));
    }

    Ok(normalized)
}

fn find_serve_index(raw_args: &[String]) -> Option<usize> {
    let mut idx = 1; // skip binary name
    let mut pending_global: Option<&'static str> = None;

    while idx < raw_args.len() {
        let token = &raw_args[idx];

        if pending_global.take().is_some() {
            idx += 1;
            continue;
        }

        // Handle global options that consume the next token
        match token.as_str() {
            "--format" => {
                pending_global = Some("--format");
                idx += 1;
                continue;
            }
            "--tasks-dir" => {
                pending_global = Some("--tasks-dir");
                idx += 1;
                continue;
            }
            "--log-level" => {
                pending_global = Some("--log-level");
                idx += 1;
                continue;
            }
            "--project" => {
                pending_global = Some("--project");
                idx += 1;
                continue;
            }
            "-f" => {
                pending_global = Some("-f");
                idx += 1;
                continue;
            }
            "-l" => {
                pending_global = Some("-l");
                idx += 1;
                continue;
            }
            "-p" => {
                pending_global = Some("-p");
                idx += 1;
                continue;
            }
            // `--config KEY=VALUE` before `serve` (DEV-281).
            "--config" => {
                pending_global = Some("--config");
                idx += 1;
                continue;
            }
            _ => {}
        }

        // Global flags with inline assignments (no extra token)
        if token.starts_with("--format=")
            || token.starts_with("--tasks-dir=")
            || token.starts_with("--log-level=")
            || token.starts_with("--project=")
            || token.starts_with("--config=")
            || (token.starts_with("-f") && token.len() > 2)
            || (token.starts_with("-l") && token.len() > 2)
            || (token.starts_with("-p") && token.len() > 2 && token != "-p")
        {
            idx += 1;
            continue;
        }

        if token == "--" {
            idx += 1;
            break;
        }

        if token.starts_with('-') {
            idx += 1;
            continue;
        }

        return if token == "serve" { Some(idx) } else { None };
    }

    // If we hit "--" terminate and search for serve afterwards as positional argument
    while idx < raw_args.len() {
        let token = &raw_args[idx];
        if token == "serve" {
            return Some(idx);
        }
        idx += 1;
    }

    None
}

/// What to write instead of a removed flag, for the error shown when Clap
/// rejects it: the filter flags of DEV-231 (values now come from the
/// configuration) and `init --template` (DEV-1181); also for `--status` on
/// `edit`, which never took one (DEV-1596).
pub fn removed_flag_hint(args: &[String]) -> Option<String> {
    if let Some(hint) = edit_status_hint(args) {
        return Some(hint);
    }
    args.iter().skip(1).find_map(|arg| {
        let flag = arg.split('=').next().unwrap_or(arg);
        let instead = match flag {
            "--high" | "-H" => "`priority:high` in `lotar list`, `--priority high` in `lotar add`",
            "--critical" | "-C" => "`priority:critical` in `lotar list`, `--priority critical` in `lotar add`",
            "--bug" => "`--type bug`",
            "--epic" => "`--type epic`",
            "--mine" | "-m" => "`mine:true` (or `--assignee @me`)",
            "--unassigned" => "`assignee:__none__`",
            // `stats due` still takes it.
            "--overdue" if !args.iter().any(|arg| arg == "stats") => "`due:overdue`",
            "--due-soon" => "`due_within:<days>` (or `--due-within <days>`)",
            "--where" => "`key=value` or `field:name=value` in the search syntax: the `lotar list` query, `--filter` in `stats effort`",
            "--select-where" | "--select-query" => "`--select '<query>'` in the search syntax",
            "--template" => return Some("'--template' was removed; write `--workflow` (it takes the same names). See `lotar help config`.".to_string()),
            _ => return None,
        };
        Some(format!("'{flag}' was removed; write {instead}. See `lotar help list`."))
    })
}

/// The command that changes a status, for `lotar edit <ID> --status X`.
fn edit_status_hint(args: &[String]) -> Option<String> {
    let command = args.iter().position(|arg| arg == "edit" || arg == "update")?;
    // `sprint update` and the like are other commands; a word after a global flag is its value.
    let before = &args[1.min(command)..command];
    let is_task_edit = match before {
        [] => true,
        [.., flag, _] if flag.starts_with('-') => true,
        [.., last] => last == "task" || last.starts_with('-'),
    };
    if !is_task_edit {
        return None;
    }
    let rest = &args[command + 1..];
    let status = rest.iter().enumerate().find_map(|(idx, arg)| match arg.strip_prefix("--status") {
        Some("") => Some(rest.get(idx + 1).map_or("<STATUS>", String::as_str)),
        Some(value) => value.strip_prefix('='),
        None => None,
    })?;
    Some(format!(
        "`edit` doesn't change the status; write `lotar status <ID> {status}`, and `lotar status <ID> {status} --assignee <HANDLE>` to set the assignee with it."
    ))
}

#[cfg(test)]
mod tests {
    use super::normalize_args;

    fn to_vec(slice: &[&str]) -> Vec<String> {
        slice.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn leaves_non_serve_commands_untouched() {
        let args = to_vec(&["lotar", "add", "task"]);
        let normalized = normalize_args(&args).unwrap();
        assert_eq!(normalized, args);
    }

    #[test]
    fn leaves_add_arguments_named_serve_untouched() {
        let args = to_vec(&["lotar", "add", "serve", "feature"]);
        let normalized = normalize_args(&args).unwrap();
        assert_eq!(normalized, args);
    }

    #[test]
    fn converts_positional_port_to_long_option() {
        let args = to_vec(&["lotar", "serve", "9090"]);
        let normalized = normalize_args(&args).unwrap();
        assert_eq!(normalized, to_vec(&["lotar", "serve", "--port", "9090"]));
    }

    #[test]
    fn converts_short_port_flag() {
        let args = to_vec(&["lotar", "serve", "-p", "4500"]);
        let normalized = normalize_args(&args).unwrap();
        assert_eq!(normalized, to_vec(&["lotar", "serve", "--port", "4500"]));
    }

    #[test]
    fn keeps_long_port_flag() {
        let args = to_vec(&["lotar", "serve", "--port", "3200"]);
        let normalized = normalize_args(&args).unwrap();
        assert_eq!(normalized, args);
    }

    #[test]
    fn respects_host_value_when_port_missing() {
        let args = to_vec(&["lotar", "serve", "--host", "0.0.0.0"]);
        let normalized = normalize_args(&args).unwrap();
        assert_eq!(normalized, to_vec(&["lotar", "serve", "--host", "0.0.0.0"]));
    }

    #[test]
    fn keeps_web_ui_path_and_allow_host_values_when_port_missing() {
        let args = to_vec(&["lotar", "serve", "--web-ui-path", "/tmp/web", "--allow-host", "tasks.example", "--port", "18791"]);
        let normalized = normalize_args(&args).unwrap();
        assert_eq!(normalized, args);
    }

    #[test]
    fn keeps_config_value_when_port_missing() {
        let args = to_vec(&["lotar", "serve", "--config", "server.port=1"]);
        let normalized = normalize_args(&args).unwrap();
        assert_eq!(normalized, args);
    }

    #[test]
    fn transforms_with_global_flags() {
        let args = to_vec(&["lotar", "--format", "json", "serve", "-p", "7000", "--open"]);
        let normalized = normalize_args(&args).unwrap();
        assert_eq!(normalized, to_vec(&["lotar", "--format", "json", "serve", "--port", "7000", "--open"]));
    }

    #[test]
    fn errors_when_short_port_missing_value() {
        let args = to_vec(&["lotar", "serve", "-p"]);
        let err = normalize_args(&args).unwrap_err();
        assert!(err.contains("--port"));
    }

    #[test]
    fn hoists_global_flags_after_subcommand() {
        let args = to_vec(&["lotar", "sprint", "list", "--format", "json"]);
        let normalized = normalize_args(&args).unwrap();
        assert_eq!(normalized, to_vec(&["lotar", "--format", "json", "sprint", "list"]));
    }

    #[test]
    fn hoists_tasks_dir_and_log_level_forms() {
        let args = to_vec(&["lotar", "sprint", "list", "--tasks-dir", "./tmp", "-linfo", "-fjson"]);
        let normalized = normalize_args(&args).unwrap();
        assert_eq!(normalized, to_vec(&["lotar", "--tasks-dir", "./tmp", "--log-level=info", "--format=json", "sprint", "list",]));
    }

    #[test]
    fn hoists_project_flag_for_subcommand() {
        let args = to_vec(&["lotar", "sprint", "list", "--project", "APP"]);
        let normalized = normalize_args(&args).unwrap();
        assert_eq!(normalized, to_vec(&["lotar", "--project", "APP", "sprint", "list"]));
    }

    #[test]
    fn stops_hoisting_after_passthrough_delimiter() {
        let args = to_vec(&["lotar", "sprint", "list", "--", "--format", "json"]);
        let normalized = normalize_args(&args).unwrap();
        assert_eq!(normalized, args);
    }

    #[test]
    fn hoists_verbose_flag() {
        let args = to_vec(&["lotar", "task", "list", "-v"]);
        let normalized = normalize_args(&args).unwrap();
        assert_eq!(normalized, to_vec(&["lotar", "-v", "task", "list"]));
    }

    #[test]
    fn hoists_project_equals_form() {
        let args = to_vec(&["lotar", "sprint", "add", "--project=TEST", "--sprint", "8", "TEST-1"]);
        let normalized = normalize_args(&args).unwrap();
        assert_eq!(normalized, to_vec(&["lotar", "--project=TEST", "sprint", "add", "--sprint", "8", "TEST-1"]));
    }

    #[test]
    fn hoists_project_with_positional_args() {
        let args = to_vec(&["lotar", "sprint", "add", "--sprint", "8", "--project", "TEST", "TEST-1", "TEST-2"]);
        let normalized = normalize_args(&args).unwrap();
        assert_eq!(normalized, to_vec(&["lotar", "--project", "TEST", "sprint", "add", "--sprint", "8", "TEST-1", "TEST-2"]));
    }

    #[test]
    fn does_not_hoist_short_p_to_avoid_serve_conflict() {
        // -p is ambiguous: it means --project globally but --port in serve.
        // Hoisting runs before serve normalization, so -p must NOT be hoisted.
        let args = to_vec(&["lotar", "sprint", "add", "-p", "TEST", "TEST-1"]);
        let normalized = normalize_args(&args).unwrap();
        assert_eq!(normalized, args);
    }

    #[test]
    fn removed_flags_get_a_hint() {
        let hint = crate::cli::preprocess::removed_flag_hint(&to_vec(&["lotar", "list", "--due-soon=3"])).unwrap();
        assert!(hint.contains("due_within"), "{hint}");
        assert!(crate::cli::preprocess::removed_flag_hint(&to_vec(&["lotar", "list", "--status", "todo"])).is_none());
        assert!(crate::cli::preprocess::removed_flag_hint(&to_vec(&["lotar", "list", "--overdue"])).is_some());
        assert!(crate::cli::preprocess::removed_flag_hint(&to_vec(&["lotar", "stats", "due", "--overdue", "--treshold=7d"])).is_none());
        let hint = crate::cli::preprocess::removed_flag_hint(&to_vec(&["lotar", "init", "--template=agile"])).unwrap();
        assert!(hint.contains("write `--workflow`"), "{hint}");
    }

    #[test]
    fn a_status_on_edit_names_the_status_command() {
        let hint = |args: &[&str]| crate::cli::preprocess::removed_flag_hint(&to_vec(args));
        for args in [
            &["lotar", "edit", "AB-1", "--status", "Done"][..],
            &["lotar", "update", "AB-1", "--status=Done"],
            &["lotar", "task", "edit", "--status", "Done", "AB-1"],
            &["lotar", "--project", "AB", "edit", "1", "--status", "Done"],
        ] {
            let hint = hint(args).unwrap_or_else(|| panic!("no hint for {args:?}"));
            assert!(hint.contains("`lotar status <ID> Done --assignee <HANDLE>`"), "{hint}");
        }
        assert!(hint(&["lotar", "sprint", "update", "3", "--status", "Done"]).is_none());
        assert!(hint(&["lotar", "edit", "AB-1", "--statu", "Done"]).is_none());
    }

    #[test]
    fn routes_excluded_filters_after_list_to_the_query() {
        let args = to_vec(&["lotar", "list", "-status:done", "-s", "Todo", "-s=Todo", "-oauth"]);
        assert_eq!(
            crate::cli::preprocess::normalize_args(&args).unwrap(),
            to_vec(&["lotar", "list", "--query-term", "-status:done", "-s", "Todo", "-s=Todo", "-oauth"])
        );
        // Excluded field terms are search text; `-i` and `-t` are flags (DEV-1627).
        let args = to_vec(&["lotar", "list", "-id:AB-1,AB-2", "-title:draft", "-i", "ui", "-tBug"]);
        assert_eq!(
            crate::cli::preprocess::normalize_args(&args).unwrap(),
            to_vec(&["lotar", "list", "--query-term", "-id:AB-1,AB-2", "--query-term", "-title:draft", "-i", "ui", "-tBug"])
        );
        // Not a list command: left alone.
        let args = to_vec(&["lotar", "add", "-status:done"]);
        assert_eq!(crate::cli::preprocess::normalize_args(&args).unwrap(), args);
    }
}
