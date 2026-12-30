//! Tasks in another repository's LoTaR (DEV-386): `lotar:DEV-374` names
//! task DEV-374 in the repo registered as `lotar` under the global `repos`
//! setting. Only `depends_on`, `related`, `parent` and `children` (epics
//! across repos, DEV-1063) may hold such references. They
//! stay one-sided (the other repo is never written) and outside the local
//! relationship graph. A reference that cannot be read, for a repo that is
//! not registered, missing, or without the task, is unresolved: a
//! prerequisite stays open, as for a deleted local one.
use crate::config::types::is_repo_name;
use crate::storage::TaskId;
use crate::storage::task::Task;
use crate::types::TaskRelationships;
use std::path::{Path, PathBuf};

/// The repo name and canonical task ID of `repo:ID`, or `None` for anything else.
pub fn parse(raw: &str) -> Option<(String, String)> {
    let (repo, id) = raw.trim().split_once(':')?;
    if !is_repo_name(repo) {
        return None;
    }
    Some((repo.to_string(), TaskId::parse(id).ok()?.canonical()))
}

/// `raw` canonicalized when it is a cross-repo reference.
pub fn canonical(raw: &str) -> Option<String> {
    parse(raw).map(|(repo, id)| format!("{repo}:{id}"))
}

/// `repo:ID` for a bare ID whose project is in no local tasks folder but in
/// exactly one registered repo (DEV-727): `HARN-2` names the ticket there.
pub fn qualify(local_root: &Path, raw: &str) -> Option<String> {
    if parse(raw).is_some() {
        return None;
    }
    let id = TaskId::parse(raw.trim()).ok()?;
    if is_local(local_root, &id) {
        return None;
    }
    match repos_with(local_root, &id.project).as_slice() {
        [repo] => Some(format!("{repo}:{}", id.canonical())),
        _ => None,
    }
}

/// The registered repos a bare ID could name (DEV-1542): empty when its
/// project is in a local tasks folder, which always wins, or in no repo.
pub fn candidates(local_root: &Path, raw: &str) -> Vec<String> {
    match TaskId::parse(raw.trim()) {
        Ok(id) if !is_local(local_root, &id) => repos_with(local_root, &id.project),
        _ => Vec::new(),
    }
}

/// [`is_local`] for an ID as it was typed.
pub fn is_local_id(local_root: &Path, raw: &str) -> bool {
    TaskId::parse(raw.trim()).is_ok_and(|id| is_local(local_root, &id))
}

/// Whether a local tasks folder holds the ID's project, or its ticket under
/// another letter case of the project.
fn is_local(local_root: &Path, id: &TaskId) -> bool {
    has_project(local_root, &id.project) || id.as_stored(local_root).is_some()
}

/// The registered repos that hold `project`; one that can't be read holds none.
fn repos_with(local_root: &Path, project: &str) -> Vec<String> {
    registry(local_root).into_keys().filter(|name| tasks_dir(local_root, name).is_ok_and(|root| has_project(&root, project))).collect()
}

/// Whether a tasks folder, or a sibling workspace root of it, holds `project`.
fn has_project(root: &Path, project: &str) -> bool {
    crate::storage::locator::StorageLocator::candidate_task_roots(root)
        .iter()
        .any(|candidate| crate::utils::store_folders::project_dirs(candidate).iter().any(|(name, _)| name == project))
}

/// [`qualify`] every bare ID in the links of a new ticket of `project`, each
/// ticket listed once per kind (DEV-1543). `project` may start with this
/// ticket, so its IDs are always local.
pub fn qualify_new_task(local_root: &Path, project: &str, relationships: &mut TaskRelationships) {
    let qualified = |raw: &str| {
        let local = TaskId::parse(raw.trim()).is_ok_and(|id| id.project == project);
        if local { None } else { qualify(local_root, raw) }
    };
    let TaskRelationships { depends_on, blocks, related, parent, children, fixes, duplicate_of, extra: _ } = relationships;
    for ids in [depends_on, blocks, related, children, fixes] {
        for index in (0..ids.len()).rev() {
            if let Some(reference) = qualified(&ids[index]) {
                if ids.iter().any(|other| canonical(other).as_ref() == Some(&reference)) {
                    ids.remove(index);
                } else {
                    ids[index] = reference;
                }
            }
        }
    }
    for id in [parent, duplicate_of].into_iter().flatten() {
        if let Some(reference) = qualified(id) {
            *id = reference;
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExternalTask {
    /// `repo:ID` with the canonical ID.
    pub reference: String,
    pub title: String,
    pub status: String,
    /// `status` as the other project configures it, when only the letter case differs (DEV-2377).
    pub configured_status: Option<String>,
    /// Done by the other repo's done-state policy for its project.
    pub done: bool,
    /// In one of the other project's `issue.wont_do_states` (DEV-1856).
    pub wont_do: bool,
    /// The task's web link from the other repo's `server.public_url`.
    pub url: Option<String>,
}

pub(crate) use crate::config::instance::registered_path;
pub use crate::config::instance::{repo_tasks_dir as tasks_dir, repos as registry};

/// Read the task `raw` (`repo:ID`) names. Moved tasks are followed to their
/// new ID; deleted ones are unresolved.
pub fn resolve(local_root: &Path, raw: &str) -> Result<ExternalTask, String> {
    resolve_with(raw, |repo| tasks_dir(local_root, repo))
}

/// [`resolve`] with the repo's tasks folder from `tasks_dir`: a caller that
/// looks up many tickets reads the repo registry once (DEV-1373).
pub fn resolve_with(raw: &str, tasks_dir: impl FnOnce(&str) -> Result<PathBuf, String>) -> Result<ExternalTask, String> {
    #[cfg(test)]
    crate::services::relationships::slow_step();
    let (repo, id) = parse(raw).ok_or_else(|| format!("'{raw}' is not a repo:ID reference"))?;
    let root = tasks_dir(&repo)?;
    let mut id = TaskId::parse(&id).map_err(|e| e.to_string())?;
    for _ in 0..=crate::storage::moves::MAX_MOVE_HOPS {
        let task = read_task(&root, &id).map_err(|reason| format!("{repo}:{} {reason}", id.canonical()))?;
        if let Some(next) = task.moved_to.as_deref().and_then(|next| TaskId::parse(next.trim()).ok()) {
            id = next;
            continue;
        }
        if task.deleted_at.is_some() {
            return Err(format!("{repo}:{} is deleted", id.canonical()));
        }
        let canonical = id.canonical();
        let config = crate::config::resolution::config_for_project(&root, Some(&id.project))
            .map_err(|e| format!("{repo}:{canonical} has an unreadable configuration: {e}"))?;
        let status = if task.status.is_empty() { config.effective_default_status().unwrap_or_default() } else { task.status.clone() };
        let done = crate::services::completion::effective_done_statuses(&config).contains(&crate::types::status_key(status.as_str()));
        return Ok(ExternalTask {
            url: config.task_url(&canonical),
            reference: format!("{repo}:{canonical}"),
            title: task.title,
            wont_do: config.is_wont_do_state(status.as_str()),
            configured_status: crate::services::completion::configured_status(&config, &status),
            status: status.to_string(),
            done,
        });
    }
    Err(format!("{repo}:{} moves too often", id.canonical()))
}

/// `raw` resolved for the REST API: the task, or why it is unresolved.
pub fn lookup(local_root: &Path, raw: &str) -> crate::api_types::CrossRepoTaskDTO {
    match resolve(local_root, raw) {
        Ok(task) => crate::api_types::CrossRepoTaskDTO {
            reference: task.reference,
            title: Some(task.title),
            status: Some(task.status),
            done: Some(task.done),
            url: task.url,
            unresolved: None,
        },
        Err(reason) => crate::api_types::CrossRepoTaskDTO {
            reference: canonical(raw).unwrap_or_else(|| raw.trim().to_string()),
            title: None,
            status: None,
            done: None,
            url: None,
            unresolved: Some(reason),
        },
    }
}

/// One line for a relationship entry: a cross-repo task with its status,
/// title and link (or why it is unresolved); any other value as it is.
pub fn describe(local_root: &Path, raw: &str) -> String {
    if parse(raw).is_none() {
        return raw.to_string();
    }
    match resolve(local_root, raw) {
        Ok(task) => {
            let mut line = format!("{} [{}] {}", task.reference, task.status, task.title);
            if let Some(url) = task.url {
                line.push_str(&format!(" {url}"));
            }
            line
        }
        Err(reason) => format!("{} (unresolved: {reason})", canonical(raw).unwrap_or_else(|| raw.to_string())),
    }
}

fn read_task(root: &Path, id: &TaskId) -> Result<Task, String> {
    // The other repo's sibling workspace roots count, as they do there.
    let locations = id.locate(root);
    let [location] = locations.as_slice() else {
        return Err(if locations.is_empty() { "does not exist".into() } else { "is stored more than once".into() });
    };
    let text = std::fs::read_to_string(&location.file).map_err(|e| format!("is unreadable: {e}"))?;
    crate::utils::yaml::from_str(&text).map_err(|e| format!("is unreadable: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_repo_references_only() {
        assert_eq!(parse("lotar:DEV-0374"), Some(("lotar".into(), "DEV-374".into())));
        assert_eq!(canonical(" my.repo_2:STD-5 "), Some("my.repo_2:STD-5".into()));
        for raw in ["DEV-374", ":DEV-1", "-x:DEV-1", "lo tar:DEV-1", "lotar:DEV", "https://x/DEV-1", "a/b:DEV-1"] {
            assert_eq!(parse(raw), None, "{raw}");
        }
    }
}
