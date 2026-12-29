//! `lotar list --all-repos` (DEV-1583): one query over this folder and every
//! folder registered in its `repos` setting. Only reads.
use crate::api_types::TaskDTO;
use crate::cli::handlers::stats::common::scope_configs;
use crate::cli::project::ProjectResolver;
use crate::config::persistence::load_global_config;
use crate::config::types::ResolvedConfig;
use crate::errors::LoTaRResult;
use crate::services::external_tasks;
use crate::services::task_list::{self, QueryFolder, TaskQueryInput};
use crate::services::task_service::TaskService;
use crate::storage::locator::StorageLocator;
use crate::storage::manager::Storage;
use crate::utils::filesystem::list_visible_subdirs;
use crate::utils::project::{find_project, project_in, resolve_project_input, unknown_project};
use crate::workspace::{TasksDirectoryResolver, TasksDirectorySource};
use jiff::Timestamp;
use std::path::{Path, PathBuf};

struct RepoFolder {
    /// The name it is registered under, `.` for this folder when it isn't.
    name: String,
    path: PathBuf,
    /// The tasks folders its listing covers: its own and those of sibling
    /// workspaces, each in one repo only.
    roots: Vec<PathBuf>,
}

/// The folders of a listing over every registered repo, this one first.
pub(super) struct AllRepos {
    here: PathBuf,
    names: Vec<String>,
    folders: Vec<QueryFolder>,
    roots: Vec<Vec<PathBuf>>,
    /// Repos left out and why, or that there are none.
    pub(super) warnings: Vec<String>,
}

pub(super) struct RepoTask {
    pub(super) repo: String,
    pub(super) id: String,
    pub(super) task: TaskDTO,
}

impl AllRepos {
    /// `project`: only the folders that hold it.
    pub(super) fn open(here: &TasksDirectoryResolver, project: Option<&str>) -> LoTaRResult<Self> {
        let (repos, mut warnings) = registered(&here.path);
        if repos.len() == 1 && warnings.is_empty() {
            warnings.push("No other repo is registered in the repos setting: listing this folder only".to_string());
        }
        let mut all = Self { here: here.path.clone(), names: Vec::new(), folders: Vec::new(), roots: Vec::new(), warnings };
        let holders = holders(&repos, project);
        if let Some(name) = project.filter(|_| holders.is_empty()) {
            let roots: Vec<&Path> = repos.iter().flat_map(|repo| &repo.roots).map(PathBuf::as_path).collect();
            // A repo left out may hold it.
            let message: Vec<String> = std::iter::once(unknown_project(name, &roots)).chain(all.warnings).collect();
            return Err(message.join("\n").into());
        }
        for (index, project) in holders {
            let repo = &repos[index];
            match folder_config(&repo.path, project.as_deref()) {
                Ok(config) => {
                    all.names.push(repo.name.clone());
                    all.folders.push(QueryFolder { root: repo.path.clone(), config, project });
                    all.roots.push(repo.roots.clone());
                }
                Err(err) if index == 0 => return Err(err),
                Err(err) => all.warnings.push(format!("repo '{}' at {} is left out: {err}", repo.name, repo.path.display())),
            }
        }
        // Only repos left out hold the project: this folder has none of its tickets.
        if all.folders.is_empty() {
            let project = project.map(|name| resolve_project_input(name, &here.path));
            all.names.push(repos[0].name.clone());
            all.folders.push(QueryFolder { root: here.path.clone(), config: folder_config(&here.path, project.as_deref())?, project });
            all.roots.push(repos[0].roots.clone());
        }
        Ok(all)
    }

    /// Whether a listed folder has a project with `name` as its prefix or configured name.
    pub(super) fn names_project(here: &TasksDirectoryResolver, name: &str) -> bool {
        registered(&here.path).0.iter().flat_map(|repo| &repo.roots).any(|root| find_project(name, root).is_some())
    }

    pub(super) fn configs(&self) -> Vec<&ResolvedConfig> {
        self.folders.iter().map(|folder| &folder.config).collect()
    }

    /// The configurations of every project the listing covers.
    pub(super) fn project_configs(&self) -> LoTaRResult<Vec<ResolvedConfig>> {
        let mut configs = Vec::new();
        for folder in &self.folders {
            let resolver = TasksDirectoryResolver { path: folder.root.clone(), source: TasksDirectorySource::CommandLineFlag };
            configs.extend(scope_configs(folder.project.as_deref(), &resolver)?);
        }
        Ok(configs)
    }

    /// See [`TaskQueryInput::skip_unknown_values`].
    pub(super) fn skip_unknown_values(&self, input: &mut TaskQueryInput) -> Option<String> {
        input.skip_unknown_values(&self.folders)
    }

    pub(super) fn run(&self, input: &TaskQueryInput) -> LoTaRResult<Vec<RepoTask>> {
        let now = Timestamp::now();
        let input = TaskQueryInput { asked_from: vec![self.here.clone()], ..input.clone() };
        let found = task_list::run_in_folders(&input, &self.folders, |index, mut query| {
            query.filter.roots = Some(self.roots[index].clone());
            task_list::run_shared(&Storage::open_read_only(&self.folders[index].root), &query, now)
        })
        .map_err(|err| err.cli_message())?;
        let (repos, tasks): (Vec<String>, Vec<_>) = found.into_iter().map(|found| (self.names[found.folder].clone(), (found.id, found.task))).unzip();
        Ok(repos.into_iter().zip(TaskService::full_tasks(tasks)).map(|(repo, (id, task))| RepoTask { repo, id, task }).collect())
    }
}

/// This folder and every registered one that can be read, each once, and why
/// the others can't.
fn registered(here: &Path) -> (Vec<RepoFolder>, Vec<String>) {
    let canonical = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let mut repos = vec![RepoFolder { name: ".".to_string(), path: here.to_path_buf(), roots: vec![canonical(here)] }];
    let mut warnings = Vec::new();
    for name in external_tasks::registry(here).into_keys() {
        let path = match external_tasks::tasks_dir(here, &name) {
            Ok(path) => path,
            Err(err) => {
                warnings.push(err);
                continue;
            }
        };
        let own = canonical(&path);
        if let Some(known) = repos.iter_mut().find(|repo| repo.roots[0] == own) {
            if known.name == "." {
                known.name = name;
            }
            continue;
        }
        if let Err(err) = std::fs::read_dir(&path) {
            warnings.push(format!("repo '{name}' at {} can't be read: {err}", path.display()));
            continue;
        }
        // A registered path without `.tasks` is taken as the tasks folder itself.
        if !path.ends_with(".tasks") && !crate::utils::paths::global_config_path(&path).exists() {
            warnings.push(format!("repo '{name}' has no .tasks folder or config.yml at {}", path.display()));
        }
        repos.push(RepoFolder { name, path, roots: vec![own] });
    }
    // A sibling workspace shows up in the listing of each folder next to it.
    // Not next to a registered path without `.tasks`: that may be a checkout,
    // and the folders beside it are other repos.
    let mut taken: Vec<PathBuf> = repos.iter().map(|repo| repo.roots[0].clone()).collect();
    for (index, repo) in repos.iter_mut().enumerate() {
        if index > 0 && !repo.path.ends_with(".tasks") {
            continue;
        }
        for root in StorageLocator::candidate_task_roots(&repo.path) {
            if !taken.contains(&root) {
                taken.push(root.clone());
                repo.roots.push(root);
            }
        }
    }
    (repos, warnings)
}

/// The folders to query, by index, and `project` as each names it: those that
/// hold a project of that prefix or name, else those with the prefix
/// generated from it. None when no folder has the project.
fn holders(repos: &[RepoFolder], project: Option<&str>) -> Vec<(usize, Option<String>)> {
    let Some(project) = project else {
        return (0..repos.len()).map(|index| (index, None)).collect();
    };
    let holding = |find: &dyn Fn(&Path) -> Option<String>| -> Vec<(usize, Option<String>)> {
        repos.iter().enumerate().filter_map(|(index, repo)| Some((index, Some(repo.roots.iter().find_map(|root| find(root))?)))).collect()
    };
    let named = holding(&|root| find_project(project, root));
    if !named.is_empty() {
        return named;
    }
    holding(&|root| project_in(project, root))
}

/// The configuration a folder's query resolves against: `project`'s, else the
/// default project's with the values of the folder's other projects, since a
/// value only one of them has would otherwise go unlisted without an error.
fn folder_config(path: &Path, project: Option<&str>) -> LoTaRResult<ResolvedConfig> {
    // The resolver reads a broken folder config as an empty one.
    if crate::utils::paths::global_config_path(path).exists() {
        load_global_config(Some(path)).map_err(|err| err.to_string())?;
    }
    let resolver = ProjectResolver::new(&TasksDirectoryResolver { path: path.to_path_buf(), source: TasksDirectorySource::CommandLineFlag })?;
    if let Some(project) = project {
        return resolver.get_project_config(project);
    }
    let mut config = match resolver.preview_default_project() {
        prefix if prefix.trim().is_empty() => resolver.get_config().clone(),
        prefix => resolver.get_project_config(&prefix)?,
    };
    for (prefix, _) in list_visible_subdirs(path) {
        if let Ok(other) = resolver.get_project_config(&prefix) {
            add_missing(&mut config.issue_states.values, other.issue_states.values);
            add_missing(&mut config.issue_priorities.values, other.issue_priorities.values);
            add_missing(&mut config.issue_types.values, other.issue_types.values);
            add_missing(&mut config.custom_fields.values, other.custom_fields.values);
        }
    }
    Ok(config)
}

fn add_missing<T: PartialEq>(values: &mut Vec<T>, others: Vec<T>) {
    for value in others {
        if !values.contains(&value) {
            values.push(value);
        }
    }
}
