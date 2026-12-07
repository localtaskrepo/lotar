use super::*;
use crate::config::{
    persistence,
    types::{ConfigError, ServeFolders},
};
use crate::storage::{TaskId, locator::StorageLocator};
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
        let home = persistence::load_home_config().unwrap_or_default();
        let local = match persistence::load_global_config(Some(primary)) {
            Ok(config) => config,
            Err(ConfigError::FileNotFound(_)) => Default::default(),
            Err(err) => return Err(format!("Cannot load config at {}: {err}", primary.display())),
        };
        let mut names = match local.server_serve.or(home.server_serve) {
            None => return Ok(None),
            Some(ServeFolders::Names(names)) => names,
            Some(ServeFolders::All(_)) => crate::services::external_tasks::registry(primary).into_keys().collect(),
        };
        if names.is_empty() {
            return Ok(None);
        }
        names.sort();
        names.dedup();
        let primary = primary.canonicalize().map_err(|err| format!("{}: {err}", primary.display()))?;
        let mut folders = vec![Folder { repo: ".".into(), path: primary.clone() }];
        for name in names {
            let path = crate::services::external_tasks::tasks_dir(&primary, &name)?;
            let path = path.canonicalize().map_err(|err| format!("repo '{name}' at {}: {err}", path.display()))?;
            if !folders.iter().any(|folder| folder.path == path) {
                folders.push(Folder { repo: name, path });
            }
        }
        // Existing monorepo task roots participate in ownership as well.
        for index in 0..folders.len() {
            for (position, path) in StorageLocator::candidate_task_roots(&folders[index].path).into_iter().enumerate() {
                if !folders.iter().any(|folder| folder.path == path) {
                    let repo = format!("{}/{position}", folders[index].repo);
                    folders.push(Folder { repo, path });
                }
            }
        }
        let projects = Self::scan(&folders)?;
        crate::services::relationships::create_locks_only_in(&primary);
        Ok(Some(Arc::new(Self { folders, projects: RwLock::new(Ok(projects)) })))
    }

    fn scan(folders: &[Folder]) -> Result<BTreeMap<String, usize>, String> {
        let mut projects = BTreeMap::new();
        for (index, folder) in folders.iter().enumerate() {
            let entries = std::fs::read_dir(&folder.path).map_err(|err| format!("Cannot read served folder {}: {err}", folder.path.display()))?;
            for entry in entries {
                let entry = entry.map_err(|err| format!("Cannot read served folder {}: {err}", folder.path.display()))?;
                let name = entry.file_name();
                let Some(prefix) = name.to_str().filter(|name| crate::storage::safety::is_valid_project_prefix(name)) else {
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

    pub(super) fn primary(&self) -> &Path {
        &self.folders[0].path
    }

    pub(crate) fn project_owner(&self, project: &str) -> Option<&Path> {
        self.projects.read().ok().and_then(|state| state.as_ref().ok()?.get(&project.to_ascii_uppercase()).map(|index| self.folders[*index].path.as_path()))
    }

    pub(super) fn owns(&self, root: &Path, project: &str) -> bool {
        self.project_owner(project) == Some(root)
    }

    pub(super) fn owns_task(&self, root: &Path, id: &str) -> bool {
        TaskId::parse(id).is_ok_and(|id| self.owns(root, &id.project))
    }

    fn project_index(&self, projects: &BTreeMap<String, usize>, name: &str) -> Option<usize> {
        if let Some(index) = projects.get(&name.trim().to_ascii_uppercase()) {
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
        let mut write_owner = 0;
        let mut ids = ["task_id", "ticket_id"].into_iter().flat_map(|key| [query(key), value(key)]).flatten().collect::<Vec<_>>();
        if path.starts_with("/api/tasks/") {
            ids.extend([query("id"), value("id")].into_iter().flatten());
        }
        if !read {
            ids.extend(["source", "target", "task"].into_iter().filter_map(value));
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
            // Sprints and releases are the server's own: hub reads list only its folder's (DEV-997).
            let own_only = path.starts_with("/api/sprints/") || path.starts_with("/api/releases/");
            if owners.len() > 1 || (own_only && owners.iter().any(|index| *index != 0)) {
                return cross_folder(&owners.iter().map(|index| self.folders[*index].path.display().to_string()).collect::<Vec<_>>().join(", "));
            }
            write_owner = owners.first().copied().unwrap_or(0);
        }
        if project.is_none() && ids.iter().any(|id| id.trim().parse::<u32>().is_ok()) {
            return bad_request("A hub request needs a fully qualified task ID or project prefix".into());
        }
        let selected = if !read {
            Some(write_owner)
        } else if path.starts_with("/api/jobs")
            || matches!(path.as_str(), "/api/projects/list" | "/api/branding")
            || path.starts_with("/api/branding/")
            || path.starts_with("/api/sprints/")
            || path.starts_with("/api/releases/")
        {
            None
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
        json!({"error":{"code":"CROSS_FOLDER","message":format!("This change spans served folders ({folders}). Change each folder's tickets separately; sprints and releases hold only the server's own folder's tickets.")}}),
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

pub(super) fn unscoped() -> Option<Arc<Hub>> {
    REQUEST.with_borrow(|req| req.as_ref().filter(|req| req.root.is_none()).map(|req| Arc::clone(&req.hub)))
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
