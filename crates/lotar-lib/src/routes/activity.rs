use super::*;
use crate::services::git_history::GitHistory;
use crate::utils::time;
use jiff::Timestamp;
use std::path::Path;

pub(super) fn register(api_server: &mut ApiServer) {
    api_server.register_read("/api/activity/feed", &["since", "until", "project", "limit"], |req: &HttpRequest| {
        let (since, until) = match activity_window(req) {
            Ok(window) => window,
            Err(response) => return response,
        };
        let limit = try_response!(query_limit(req, Some(FEED_MAX_LIMIT))).unwrap_or(FEED_DEFAULT_LIMIT);
        let project = req.query.get("project").map(|s| s.as_str());
        let feeds =
            try_response!(read_folders(req, |repo_root, tasks_rel| { GitHistory::list_activity_feed(repo_root, tasks_rel, since, until, project, limit) }));
        ok_json(200, json!({"data": GitHistory::merge_activity_feeds(feeds, limit)}))
    });

    // GET /api/activity/series?group=author|day|week|project[&since=ISO][&until=ISO][&project=PREFIX]

    api_server.register_read("/api/activity/series", &["group", "since", "until", "project"], |req: &HttpRequest| {
        // Parse group
        let gb = match req.query.get("group").map(|s| s.as_str()) {
            Some("author") => crate::services::git_history::GroupBy::Author,
            Some("day") => crate::services::git_history::GroupBy::Day,
            Some("week") => crate::services::git_history::GroupBy::Week,
            Some("project") => crate::services::git_history::GroupBy::Project,
            None => crate::services::git_history::GroupBy::Day,
            Some(other) => {
                return bad_request(format!("Invalid group '{other}': use author, day, week or project"));
            }
        };
        // Parse since/until
        let (since, until) = match activity_window(req) {
            Ok(window) => window,
            Err(response) => return response,
        };
        let project = req.query.get("project").map(|s| s.as_str());
        let commits: Vec<_> =
            try_response!(read_folders(req, |repo_root, tasks_rel| { GitHistory::activity_commits(repo_root, tasks_rel, since, until, gb, project) }))
                .into_iter()
                .flatten()
                .collect();
        ok_json(200, json!({"data": GitHistory::count_activity(&commits)}))
    });
}

/// What `read` finds in the git history of each folder the request covers: on a
/// hub without `project` every served one, else the request's own (DEV-2069).
/// It takes a folder's repository root and its tasks directory in there. A
/// served folder outside git has no history to read; a 400 when none is in git.
fn read_folders<T: Send>(req: &HttpRequest, read: impl Fn(&Path, &Path) -> Result<Vec<T>, String> + Sync) -> Result<Vec<Vec<T>>, HttpResponse> {
    let hub = hub::unscoped().filter(|_| !req.query.contains_key("project"));
    let mut folders: Vec<_> = hub.iter().flat_map(|hub| hub.roots()).filter_map(crate::utils::git::tasks_repository).collect();
    if folders.is_empty() {
        folders.push(resolve_repo_tasks_paths()?);
    }
    // Each folder costs a few git calls: side by side, the slowest one sets the time.
    let answers: Vec<_> = std::thread::scope(|scope| {
        let reads: Vec<_> = folders.iter().map(|(repo_root, tasks_rel)| scope.spawn(|| read(repo_root, tasks_rel))).collect();
        reads.into_iter().map(|read| read.join().unwrap_or_else(|_| Err("Reading a folder's git history failed".into()))).collect()
    });
    answers
        .into_iter()
        .collect::<Result<_, String>>()
        .map_err(|e| if e.starts_with("Unknown project") || e.starts_with("Invalid project filter") { bad_request(e) } else { internal_error(e) })
}

/// Feed items a request gets without `limit`, and the most it may ask for
/// (DEV-1338).
const FEED_DEFAULT_LIMIT: usize = 50;
const FEED_MAX_LIMIT: usize = 1000;

/// `since`/`until` window (RFC 3339), defaulting to the last 30 days. A
/// value that does not parse is a 400, not a silent default (DEV-276).
fn activity_window(req: &HttpRequest) -> Result<(Timestamp, Timestamp), HttpResponse> {
    let parse = |key: &str| -> Result<Option<Timestamp>, HttpResponse> {
        match req.query.get(key).map(|s| s.trim()).filter(|s| !s.is_empty()) {
            None => Ok(None),
            Some(raw) => time::parse_rfc3339(raw)
                .map(Some)
                .map_err(|_| bad_request(format!("Invalid {key} '{raw}': use an RFC 3339 timestamp such as 2026-01-31T00:00:00Z"))),
        }
    };
    let now = Timestamp::now();
    let since = parse("since")?.unwrap_or(now - time::days(30));
    let until = parse("until")?.unwrap_or(now);
    Ok((since, until))
}
