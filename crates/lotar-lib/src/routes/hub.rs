use super::*;
use crate::api_types::RecordFolder;
use crate::storage::TaskId;
use crate::workspace::TasksDirectorySource;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

#[derive(Debug)]
pub(crate) struct Hub {
    folders: Vec<Folder>,
    projects: RwLock<Result<BTreeMap<String, usize>, String>>,
}

#[derive(Debug)]
pub(super) struct Folder {
    pub(super) repo: String,
    pub(super) path: PathBuf,
}

impl Hub {
    pub(crate) fn load(primary: &Path) -> Result<Option<Arc<Self>>, String> {
        let Some(folders) = crate::config::instance::served_folders(primary)? else {
            return Ok(None);
        };
        let folders: Vec<Folder> = folders.into_iter().map(|(repo, path)| Folder { repo, path }).collect();
        let projects = Self::scan(&folders)?;
        crate::services::relationships::create_locks_only_in(&folders[0].path);
        Ok(Some(Arc::new(Self { folders, projects: RwLock::new(Ok(projects)) })))
    }

    fn scan(folders: &[Folder]) -> Result<BTreeMap<String, usize>, String> {
        let mut projects = BTreeMap::new();
        for (index, folder) in folders.iter().enumerate() {
            let stores = crate::utils::store_folders::non_project_folders(&folder.path);
            let entries = std::fs::read_dir(&folder.path).map_err(|err| format!("Cannot read served folder {}: {err}", folder.path.display()))?;
            for entry in entries {
                let entry = entry.map_err(|err| format!("Cannot read served folder {}: {err}", folder.path.display()))?;
                let name = entry.file_name();
                let Some(prefix) =
                    name.to_str().filter(|name| crate::storage::safety::is_valid_project_prefix(name) && !stores.iter().any(|store| store == name))
                else {
                    continue;
                };
                if !entry.path().is_dir() {
                    continue;
                }
                if let Some(other) = projects.insert(prefix.to_ascii_uppercase(), index) {
                    return Err(format!("Project prefix {prefix} is held by both {} and {}", folders[other].path.display(), folder.path.display()));
                }
            }
        }
        Ok(projects)
    }

    pub(crate) fn refresh(&self) {
        if let Ok(mut projects) = self.projects.write() {
            *projects = Self::scan(&self.folders);
        }
    }

    /// Why hub requests fail closed now: two served folders hold the same prefix.
    pub(crate) fn conflict(&self) -> Option<String> {
        match self.projects.read() {
            Ok(projects) => projects.as_ref().err().cloned(),
            Err(err) => Some(err.to_string()),
        }
    }

    pub(crate) fn roots(&self) -> impl Iterator<Item = &Path> {
        self.folders.iter().map(|folder| folder.path.as_path())
    }

    /// Each served folder with the name `GET /api/jobs` keys its queue by.
    pub(crate) fn repos(&self) -> impl Iterator<Item = (&str, &Path)> {
        self.folders.iter().map(|folder| (folder.repo.as_str(), folder.path.as_path()))
    }

    pub(super) fn folders(&self) -> &[Folder] {
        &self.folders
    }

    pub(crate) fn primary(&self) -> &Path {
        &self.folders[0].path
    }

    pub(crate) fn project_owner(&self, project: &str) -> Option<&Path> {
        self.projects.read().ok().and_then(|state| state.as_ref().ok()?.get(&project.to_ascii_uppercase()).map(|index| self.folders[*index].path.as_path()))
    }

    pub(super) fn owns(&self, root: &Path, project: &str) -> bool {
        self.project_owner(project) == Some(root)
    }

    pub(crate) fn owns_task(&self, root: &Path, id: &str) -> bool {
        TaskId::parse(id).is_ok_and(|id| self.owns(root, &id.project))
    }

    /// How many tickets wait for the server's user in every served folder (DEV-1574).
    pub(crate) fn waiting_for_you(&self) -> crate::api_types::WaitingForYouEvent {
        crate::services::status_feed::waiting_for_you(self.roots(), |root, id| self.owns_task(root, id))
    }

    /// The tickets in a waiting status in every served folder.
    pub(crate) fn tickets_in_waiting(&self) -> Vec<crate::services::status_feed::TicketInWaiting> {
        crate::services::status_feed::tickets_in_waiting(self.roots(), |root, id| self.owns_task(root, id))
    }

    fn project_index(&self, projects: &BTreeMap<String, usize>, name: &str) -> Option<usize> {
        let name = name.trim();
        if let Some(index) = projects.get(&name.to_ascii_uppercase()) {
            return Some(*index);
        }
        self.folders.iter().enumerate().find_map(|(index, folder)| {
            let prefix = crate::utils::project::resolve_project_input(name, &folder.path);
            (projects.get(&prefix.to_ascii_uppercase()) == Some(&index)).then_some(index)
        })
    }

    pub(crate) fn dispatch(self: &Arc<Self>, req: &HttpRequest, handler: impl FnOnce() -> HttpResponse) -> HttpResponse {
        let path = req.path.trim_end_matches('/').to_ascii_lowercase();
        let read = req.method.eq_ignore_ascii_case("GET") || matches!(path.as_str(), "/api/attachments/info" | "/api/files/resolve" | "/api/sync/validate");
        let body = if req.method.eq_ignore_ascii_case("POST") { serde_json::from_slice::<serde_json::Value>(&req.body).ok() } else { None };
        let value = |key| body.as_ref().and_then(|body| body.get(key)).and_then(serde_json::Value::as_str);
        if !read {
            self.refresh();
        }
        let snapshot = match self.projects.read() {
            Ok(projects) => projects,
            Err(err) => return internal_error(err),
        };
        let projects = match snapshot.as_ref() {
            Ok(projects) => projects,
            Err(err) => return conflict(err),
        };
        let from_id = |id: &str| TaskId::parse(id.trim()).ok().and_then(|id| projects.get(&id.project.to_ascii_uppercase()).copied());
        let by_project = |project: &str| self.project_index(projects, project);
        let query = |key| req.query.get(key).map(String::as_str);
        let project = value("project").or_else(|| query("project"));
        // A folder's sprints and releases hold only its own tickets: their
        // writes go to the server's own folder (DEV-997), or to the one
        // `?folder=` names, as the CLI in a served folder does (DEV-1460).
        // An unscoped relationship repair, a change for every project of
        // a folder, names the folder too; other writes, a project-scoped
        // repair included, keep their routing (DEV-1425, DEV-1426).
        // Reads of sprints, releases and sync reports take it as well (DEV-1575).
        // A new ticket whose project no folder holds starts it there (DEV-1940).
        let own_only = path.starts_with("/api/sprints/") || path.starts_with("/api/releases/");
        let by_folder = own_only
            || (read && path.starts_with("/api/sync/reports/"))
            || (path == "/api/relationships/repair" && project.is_none())
            || path == "/api/tasks/add";
        let folder = match query("folder").filter(|_| by_folder) {
            Some(folder) => {
                let canonical = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
                let wanted = canonical(Path::new(folder));
                match self.folders.iter().position(|served| canonical(&served.path) == wanted) {
                    Some(index) => Some(index),
                    None => return bad_request(format!("{folder} is not a folder this server serves")),
                }
            }
            None => None,
        };
        let mut write_owner = 0;
        let mut ids = ["task_id", "ticket_id"].into_iter().flat_map(|key| [query(key), value(key)]).flatten().collect::<Vec<_>>();
        if path.starts_with("/api/tasks/") {
            ids.extend([query("id"), value("id")].into_iter().flatten());
        }
        if !read {
            ids.extend(["source", "task"].into_iter().filter_map(value));
            ids.extend(
                body.as_ref()
                    .and_then(|body| body.get("tasks"))
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(serde_json::Value::as_str),
            );
            let generated_prefix = if path == "/api/projects/create" && value("prefix").is_none_or(|prefix| prefix.trim().is_empty()) {
                value("name").and_then(|name| crate::utils::project::generate_unique_project_prefix(name.trim(), &self.folders[0].path).ok())
            } else {
                None
            };
            // A body's project wins over the page's `?project=` filter.
            let mut owners = ids
                .iter()
                .filter_map(|id| from_id(id))
                .chain([project, value("prefix"), generated_prefix.as_deref()].into_iter().flatten().filter_map(by_project))
                .collect::<Vec<_>>();
            owners.sort_unstable();
            owners.dedup();
            // A relationship's `target` picks no folder: only the source's is
            // written, and a target in another repo is stored there as
            // `repo:ID` or refused (DEV-1543).
            ids.extend(value("target"));
            let own_folder = own_only.then(|| folder.unwrap_or(0));
            if owners.len() > 1 || own_folder.is_some_and(|own| owners.iter().any(|index| *index != own)) {
                let mut spanned = owners.clone();
                spanned.extend(own_folder);
                spanned.sort_unstable();
                spanned.dedup();
                return cross_folder(&spanned.iter().map(|index| self.folders[*index].path.display().to_string()).collect::<Vec<_>>().join(", "));
            }
            write_owner = own_folder.or(owners.first().copied()).or(folder).unwrap_or(0);
        }
        if project.is_none() && ids.iter().any(|id| id.trim().parse::<u32>().is_ok()) {
            return bad_request("A hub request needs a fully qualified task ID or project prefix".into());
        }
        let selected = if !read {
            Some(write_owner)
        } else if path.starts_with("/api/jobs") || matches!(path.as_str(), "/api/projects/list" | "/api/branding") || path.starts_with("/api/branding/") {
            None
        } else if by_folder {
            // Without a folder or a served project the read covers every folder.
            folder.or_else(|| project.and_then(by_project))
        } else {
            ids.iter().find_map(|id| from_id(id)).or_else(|| project.and_then(by_project))
        };
        let mut root = selected.map(|index| self.folders[index].path.clone());
        drop(snapshot);
        if !read
            && matches!(path.as_str(), "/api/jobs/cancel" | "/api/jobs/message" | "/api/jobs/answer")
            && let Some(id) = value("id")
        {
            // A job's controls act in the folder whose log holds it.
            match super::jobs::find_hub_job(self, id) {
                Ok(Some(found)) => root = Some(found.root.to_path_buf()),
                Err(response) => return response,
                Ok(None) => {}
            }
        }
        REQUEST.with(|context| {
            let old = context.replace(Some(RequestWorkspace { hub: Arc::clone(self), root }));
            let _reset = ResetRequest(old);
            handler()
        })
    }
}

fn cross_folder(folders: &str) -> HttpResponse {
    ok_json(
        400,
        json!({"error":{"code":"CROSS_FOLDER","message":format!("This change spans served folders ({folders}). Change each folder's tickets separately; a folder's sprints and releases hold only its own tickets.")}}),
    )
}

struct RequestWorkspace {
    hub: Arc<Hub>,
    root: Option<PathBuf>,
}

thread_local! {
    static REQUEST: RefCell<Option<RequestWorkspace>> = const { RefCell::new(None) };
}

struct ResetRequest(Option<RequestWorkspace>);

impl Drop for ResetRequest {
    fn drop(&mut self) {
        REQUEST.with(|context| context.replace(self.0.take()));
    }
}

/// The hub that answers the request, if one does.
pub(super) fn serving() -> Option<Arc<Hub>> {
    REQUEST.with_borrow(|req| req.as_ref().map(|req| Arc::clone(&req.hub)))
}

pub(super) fn unscoped() -> Option<Arc<Hub>> {
    REQUEST.with_borrow(|req| req.as_ref().filter(|req| req.root.is_none()).map(|req| Arc::clone(&req.hub)))
}

/// On a hub, the folders the IDs of the request are read from: the one it is
/// for, then every served one.
pub(super) fn asked_from() -> Vec<PathBuf> {
    REQUEST
        .with_borrow(|req| req.as_ref().map(|req| req.root.as_deref().into_iter().chain(req.hub.roots()).map(Path::to_path_buf).collect()).unwrap_or_default())
}

/// On a hub, the folder the request reads or writes, as `?folder=` takes it.
pub(super) fn request_folder() -> Option<String> {
    REQUEST.with_borrow(|req| req.as_ref().map(|req| req.root.as_deref().unwrap_or_else(|| req.hub.primary()).display().to_string()))
}

/// The request's `project`; an empty or blank one is none.
pub(super) fn named_project(req: &HttpRequest) -> Option<&str> {
    req.query.get("project").map(String::as_str).filter(|project| !project.trim().is_empty())
}

/// The folders a read of sprints, releases or sync reports covers: on a hub every served one, unless the request
/// names a folder or project; none when no served folder holds the project (DEV-1575). Each comes with the path its
/// records carry as `folder` on a hub.
pub(super) fn record_folders(req: &HttpRequest) -> Result<Vec<(TasksDirectoryResolver, Option<String>)>, HttpResponse> {
    let Some(hub) = unscoped() else {
        return Ok(vec![(resolve_tasks_dir()?, request_folder())]);
    };
    if named_project(req).is_some() {
        return Ok(Vec::new());
    }
    Ok(hub.roots().map(|root| (resolver(root.to_path_buf()), Some(root.display().to_string()))).collect())
}

/// The folder to read one record from: the first covered one that `holds` it, else the request's own, whose answer
/// then says that it is missing.
pub(super) fn record_folder(req: &HttpRequest, holds: impl Fn(&Path) -> bool) -> Result<(TasksDirectoryResolver, Option<String>), HttpResponse> {
    match record_folders(req)?.into_iter().find(|(resolver, _)| holds(&resolver.path)) {
        Some(found) => Ok(found),
        None => Ok((resolve_tasks_dir()?, request_folder())),
    }
}

/// Every served folder with its projects; empty outside a hub.
pub(super) fn served_projects() -> Vec<RecordFolder> {
    let Some(hub) = REQUEST.with_borrow(|req| req.as_ref().map(|req| Arc::clone(&req.hub))) else {
        return Vec::new();
    };
    let projects = hub.projects.read().ok().and_then(|projects| projects.as_ref().ok().cloned()).unwrap_or_default();
    hub.folders
        .iter()
        .enumerate()
        .map(|(index, folder)| RecordFolder {
            folder: folder.path.display().to_string(),
            projects: projects.iter().filter(|(_, owner)| **owner == index).map(|(prefix, _)| prefix.clone()).collect(),
            missing_sprints: Vec::new(),
        })
        .collect()
}

/// Whether the request's folder owns this ticket; true outside a hub.
pub(super) fn request_owns_task(id: &str) -> bool {
    REQUEST.with_borrow(|req| req.as_ref().is_none_or(|req| req.hub.owns_task(req.root.as_deref().unwrap_or_else(|| req.hub.primary()), id)))
}

pub(super) fn primary_config() -> Option<crate::config::types::ResolvedConfig> {
    let hub = REQUEST.with_borrow(|req| req.as_ref().map(|req| Arc::clone(&req.hub)))?;
    crate::config::resolution::config_for_project(hub.primary(), None).ok()
}

pub(super) fn resolver(root: PathBuf) -> TasksDirectoryResolver {
    TasksDirectoryResolver { path: root, source: TasksDirectorySource::CommandLineFlag }
}

pub(super) fn request_resolver() -> Option<TasksDirectoryResolver> {
    REQUEST.with_borrow(|req| req.as_ref().map(|req| resolver(req.root.as_ref().unwrap_or(&req.hub.folders[0].path).clone())))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two repos may keep their uploads in a folder of the same name (DEV-2356).
    #[test]
    fn a_store_folder_is_no_project_two_repos_share() {
        let tmp = tempfile::tempdir().unwrap();
        let folders = ["one", "two"].map(|repo| {
            let path = tmp.path().join(repo);
            std::fs::create_dir_all(path.join("uploads")).unwrap();
            std::fs::create_dir_all(path.join(repo.to_uppercase())).unwrap();
            std::fs::write(path.join("config.yml"), "attachments:\n  dir: uploads\n").unwrap();
            Folder { repo: repo.to_string(), path }
        });
        let projects = Hub::scan(&folders).unwrap();
        assert_eq!(projects.into_iter().collect::<Vec<_>>(), [("ONE".to_string(), 0), ("TWO".to_string(), 1)]);
    }
}
