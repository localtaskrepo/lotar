//! GitHub REST calls: issue listing, search, create/update and fetch.

use super::*;

pub(super) fn github_list_issues(client: &SyncClient, remote: &SyncRemoteConfig, warnings: &mut Vec<String>) -> LoTaRResult<Vec<JsonValue>> {
    let repo = remote.repo.as_deref().ok_or_else(|| LoTaRError::ValidationError("GitHub remote must define repo".to_string()))?;
    let normalized_repo = normalize_github_repo(repo);
    if let Some(filter) = remote.filter.as_deref() {
        let trimmed = filter.trim();
        if !trimmed.is_empty() {
            warnings.push("GitHub filter uses search API (results may omit fields and are capped at 1000)".to_string());
            return github_search_issues(client, &normalized_repo, trimmed, warnings);
        }
    }

    let mut issues = Vec::new();
    let mut page = 1u32;
    loop {
        let url = format!("{}/repos/{}/issues", client.auth.api_base, normalized_repo);
        let req = client.agent.get(&url).query("state", "all").query("per_page", "100").query("page", page.to_string()).force_send_body();
        let payload = send_json_request(client, req, None)?;
        let batch = payload.as_array().cloned().unwrap_or_default();
        if batch.is_empty() {
            break;
        }
        for issue in &batch {
            if issue.get("pull_request").is_some() {
                continue;
            }
            issues.push(issue.clone());
        }
        if batch.len() < 100 {
            break;
        }
        page += 1;
    }
    Ok(issues)
}

pub(super) fn github_fetch_repo(client: &SyncClient, repo: &str) -> LoTaRResult<JsonValue> {
    let url = format!("{}/repos/{}", client.auth.api_base, normalize_github_repo(repo));
    let req = client.agent.get(&url).force_send_body();
    send_json_request(client, req, None)
}

/// The name GitHub's answer gives the repository, when it isn't `repo` any more.
pub(super) fn github_new_name(repo: &str, answer: &JsonValue) -> Option<String> {
    let name = answer.get("full_name").and_then(|v| v.as_str())?;
    (normalize_github_repo(name) != normalize_github_repo(repo)).then(|| name.to_string())
}

/// The search query for a remote's `filter`. Without a state term GitHub finds
/// open and closed issues; it has no `state:all` and matches nothing for it, so
/// that term is dropped (DEV-1736).
pub(super) fn github_build_search_query(repo: &str, filter: &str) -> String {
    let mut query = format!("repo:{} type:issue", normalize_github_repo(repo));
    let mut quoted = false;
    let terms = filter.split(|c: char| {
        quoted ^= c == '"';
        !quoted && c.is_whitespace()
    });
    for term in terms.filter(|term| !term.is_empty() && !term.replace('"', "").eq_ignore_ascii_case("state:all")) {
        query.push(' ');
        query.push_str(term);
    }
    query
}

pub(super) fn github_validate_search(client: &SyncClient, repo: &str, filter: &str, warnings: &mut Vec<String>) -> LoTaRResult<()> {
    warnings.push("GitHub filter uses search API (results may omit fields and are capped at 1000)".to_string());
    let query = github_build_search_query(repo, filter);
    let url = format!("{}/search/issues", client.auth.api_base);
    let req = client.agent.get(&url).query("q", &query).query("per_page", "1").query("page", "1").force_send_body();
    let _ = send_json_request(client, req, None)?;
    Ok(())
}

pub(super) fn github_search_issues(client: &SyncClient, repo: &str, filter: &str, warnings: &mut Vec<String>) -> LoTaRResult<Vec<JsonValue>> {
    let mut issues = Vec::new();
    let mut page = 1u32;
    let mut total_processed = 0usize;
    let mut query = github_build_search_query(repo, filter);
    let mut renamed = false;

    loop {
        let url = format!("{}/search/issues", client.auth.api_base);
        let req = client.agent.get(&url).query("q", &query).query("per_page", "100").query("page", page.to_string()).force_send_body();
        let payload = match send_request(client, req, None) {
            Ok(payload) => payload,
            // The search refuses a renamed repository's old name instead of redirecting it.
            Err(failure) if failure.status == Some(422) && page == 1 && !renamed => {
                let Some(name) = github_fetch_repo(client, repo).ok().and_then(|answer| github_new_name(repo, &answer)) else {
                    return Err(failure.error);
                };
                query = github_build_search_query(&name, filter);
                renamed = true;
                continue;
            }
            Err(failure) => return Err(failure.error),
        };
        let batch = payload.get("items").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        if batch.is_empty() {
            break;
        }
        for issue in &batch {
            if issue.get("pull_request").is_some() {
                continue;
            }
            issues.push(issue.clone());
        }
        total_processed += batch.len();
        if batch.len() < 100 {
            break;
        }
        if total_processed >= 1000 {
            warnings.push("GitHub search results truncated at 1000 issues".to_string());
            break;
        }
        page += 1;
    }
    // Search results are full issue objects (title, body, state, labels,
    // assignees, state_reason, ...), so no per-issue refetch: that cost up to
    // 1000 extra requests per pull (DEV-286).
    Ok(issues)
}

pub(super) fn github_create_issue(client: &SyncClient, repo: &str, payload: &GithubIssuePayload) -> Result<u64, RequestError> {
    let url = format!("{}/repos/{}/issues", client.auth.api_base, normalize_github_repo(repo));
    let req = client.agent.post(&url);
    let response = send_request(client, req, Some(payload.to_json(false)))?;
    response.get("number").and_then(|v| v.as_u64()).ok_or_else(|| LoTaRError::SerializationError("Missing GitHub issue number".to_string()).into())
}

pub(super) fn github_update_issue(client: &SyncClient, repo: &str, number: u64, payload: &GithubIssuePayload) -> LoTaRResult<()> {
    let url = format!("{}/repos/{}/issues/{}", client.auth.api_base, normalize_github_repo(repo), number);
    let req = client.agent.patch(&url);
    send_json_request(client, req, Some(payload.to_json(true)))?;
    Ok(())
}

pub(super) fn github_fetch_issue(client: &SyncClient, repo: &str, number: u64) -> LoTaRResult<JsonValue> {
    let url = format!("{}/repos/{}/issues/{}", client.auth.api_base, normalize_github_repo(repo), number);
    let req = client.agent.get(&url).force_send_body();
    send_json_request(client, req, None)
}

/// The number of the milestone titled `title`, listing the repository's
/// milestones once per push. A leading `v` is ignored on both sides, so
/// version `0.15.0` finds milestone `v0.15.0`.
pub(super) fn resolve_github_milestone(client: &SyncClient, repo: &str, title: &str, lookup: &mut LookupCache) -> Result<u64, String> {
    let milestones = lookup
        .github_milestones
        .get_or_insert_with(|| github_list_milestones(client, repo).map_err(|err| format!("Failed to list GitHub milestones in {repo}: {err}")))
        .as_ref()
        .map_err(Clone::clone)?;
    let wanted = without_version_prefix(title);
    milestones
        .iter()
        .find(|(name, _)| name.trim() == title)
        .or_else(|| milestones.iter().find(|(name, _)| eq_letters(without_version_prefix(name), wanted)))
        .map(|(_, number)| *number)
        .ok_or_else(|| format!("GitHub milestone '{title}' does not exist in {}; create it on GitHub first", normalize_github_repo(repo)))
}

pub(super) fn github_list_milestones(client: &SyncClient, repo: &str) -> LoTaRResult<Vec<(String, u64)>> {
    let mut milestones = Vec::new();
    let mut page = 1u32;
    loop {
        let url = format!("{}/repos/{}/milestones", client.auth.api_base, normalize_github_repo(repo));
        let req = client.agent.get(&url).query("state", "all").query("per_page", "100").query("page", page.to_string()).force_send_body();
        let batch = send_json_request(client, req, None)?.as_array().cloned().unwrap_or_default();
        milestones.extend(batch.iter().filter_map(|item| Some((item.get("title")?.as_str()?.to_string(), item.get("number")?.as_u64()?))));
        if batch.len() < 100 {
            break;
        }
        page += 1;
    }
    Ok(milestones)
}

pub(super) fn normalize_github_repo(value: &str) -> String {
    value.trim().trim_start_matches('/').trim_end_matches('/').to_ascii_lowercase()
}
