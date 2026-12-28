//! The `parent:` filter (DEV-1061): the children of the tickets it names,
//! which may be in another registered repo, as may the children (DEV-2202).
//! Other repos are only read, and only when an ID could name a ticket there.
use crate::services::external_tasks;
use crate::services::task_query::TaskQueryView;
use crate::services::task_service::TaskService;
use crate::storage::identity::{TaskId, aliases_match};
use crate::storage::locator::StorageLocator;
use crate::storage::manager::Storage;
use crate::utils::filesystem::list_visible_subdirs;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The `parent:` terms of a query; none keep every task.
#[derive(Debug, Clone, Default)]
pub struct ParentFilter {
    ids: Vec<String>,
    /// See [`crate::services::task_list::TaskQueryInput::asked_from`].
    asked_from: Vec<PathBuf>,
}

impl ParentFilter {
    pub(crate) fn new(ids: &[String], asked_from: Vec<PathBuf>) -> Self {
        Self { ids: ids.iter().map(|raw| raw.trim().to_string()).filter(|raw| !raw.is_empty()).collect(), asked_from }
    }

    /// Keep tasks whose `parent` is one of the tickets, or that one of them
    /// lists in `children`. The IDs match in any letter case, as `id:` does
    /// (DEV-1950). An ID that names no task keeps nothing.
    pub(crate) fn apply<T: TaskQueryView>(&self, storage: &Storage, tasks: &mut Vec<(String, T)>) {
        if self.ids.is_empty() {
            return;
        }
        let root = storage.root_path.as_path();
        let asked_from = if self.asked_from.is_empty() { &[root.to_path_buf()] } else { self.asked_from.as_slice() };
        // An ID that names no ticket is read in this folder only when the query was asked from it:
        // under `--all-repos`, each repo would take it for its own ticket (DEV-2211).
        let unnamed_from = asked_from.iter().find(|dir| *dir == root).unwrap_or(&asked_from[0]);
        let local_roots = StorageLocator::candidate_task_roots(root);
        let epics: Vec<Epic> = self
            .ids
            .iter()
            .filter_map(|raw| Ticket::named(asked_from, raw).or_else(|| Ticket::meant_in(unnamed_from, raw)))
            .map(|ticket| Epic::read(ticket, storage, &local_roots))
            .collect();
        // Many tasks name the same parent: look each up once.
        let mut parents: HashMap<String, Option<Ticket>> = HashMap::new();
        tasks.retain(|(id, task)| {
            let names_epic = task.parent_ref().is_some_and(|raw| {
                epics.iter().any(|epic| {
                    epic.may_be(raw)
                        && (epic.local && external_tasks::parse(raw).is_none()
                            || parents
                                .entry(raw.to_string())
                                .or_insert_with(|| Ticket::meant_in(root, raw))
                                .as_ref()
                                .is_some_and(|parent| parent.is(&epic.ticket)))
                })
            });
            names_epic || epics.iter().any(|epic| epic.lists(root, id))
        });
    }
}

/// A ticket a `parent:` term names.
struct Epic {
    ticket: Ticket,
    /// In the queried folder or a sibling workspace, where a plain ID means the ticket here.
    local: bool,
    children: Vec<String>,
}

impl Epic {
    /// A ticket that is missing or can't be read has no known children.
    fn read(ticket: Ticket, storage: &Storage, local_roots: &[PathBuf]) -> Self {
        let local = ticket.unregistered.is_none() && local_roots.contains(&ticket.home);
        let children = |storage: &Storage| {
            let spellings = ticket.id.in_any_case(&storage.root_path).into_iter();
            spellings
                .filter_map(|id| TaskService::read(storage, &id.canonical(), None, true).ok())
                .flat_map(|epic| epic.relationships.children)
                .collect::<Vec<_>>()
        };
        let children = if local {
            children(storage)
        } else if ticket.unregistered.is_none() && !holding(&ticket.home, &ticket.id).is_empty() {
            children(&Storage::open_read_only(&ticket.home))
        } else {
            Vec::new()
        };
        Self { ticket, local, children }
    }

    /// Whether `raw` has the ticket's ID, in whichever repo.
    fn may_be(&self, raw: &str) -> bool {
        plain_id(raw).is_some_and(|id| id.same_in_any_case(&self.ticket.id))
    }

    /// Whether the epic's `children` hold ticket `id` of the folder `root`.
    fn lists(&self, root: &Path, id: &str) -> bool {
        self.children.iter().any(|child| {
            if self.local && external_tasks::parse(child).is_none() {
                return aliases_match(child, id);
            }
            let (Some(listed), Ok(id)) = (plain_id(child), TaskId::parse(id)) else {
                return false;
            };
            listed.same_in_any_case(&id) && Ticket::meant_in(&self.ticket.home, child).is_some_and(|child| child.is(&Ticket::stored(root, id)))
        })
    }
}

/// The ticket a reference means: its folder instead of a repo's name, since
/// one repo can be registered under several.
#[derive(Debug)]
struct Ticket {
    /// The tasks folder that holds it; where it should be when that is missing.
    home: PathBuf,
    /// The repo name that isn't registered in `home`: no ticket anyone can find.
    unregistered: Option<String>,
    id: TaskId,
}

impl Ticket {
    fn is(&self, other: &Self) -> bool {
        self.home == other.home && self.unregistered == other.unregistered && self.id.same_in_any_case(&other.id)
    }

    /// Ticket `id` of the tasks folder `dir`, which may be in a sibling workspace of it.
    fn stored(dir: &Path, id: TaskId) -> Self {
        let own_roots = roots(dir);
        let mut homes: Vec<PathBuf> =
            id.in_any_case(dir).iter().flat_map(|id| id.locate(dir)).map(|location| location.root).filter(|root| own_roots.contains(root)).collect();
        homes.dedup();
        let home = if homes.len() == 1 { homes.pop() } else { None };
        Self { home: home.unwrap_or_else(|| canonical(dir)), unregistered: None, id }
    }

    /// What `raw` in a ticket of the folder `root` means.
    fn meant_in(root: &Path, raw: &str) -> Option<Self> {
        Self::named(&[root.to_path_buf()], raw).or_else(|| Some(Self::stored(root, plain_id(raw)?)))
    }

    /// The ticket `raw` names, asked from these folders: a plain ID means the
    /// ticket of the first one that has its project, else of the only
    /// registered repo that does. `None` when that leaves it open.
    fn named(asked_from: &[PathBuf], raw: &str) -> Option<Self> {
        let first = asked_from.first()?;
        let id = plain_id(raw)?;
        let Some((repo, _)) = external_tasks::parse(raw) else {
            let dir = asked_from.iter().find(|dir| !holding(dir, &id).is_empty()).cloned().or_else(|| only_repo_with(first, &id))?;
            return Some(Self::stored(&dir, id));
        };
        let registered = asked_from.iter().find_map(|dir| Some((dir, external_tasks::registered_path(dir, &repo)?)));
        Some(match registered {
            None => Self { home: canonical(first), unregistered: Some(repo), id },
            Some((dir, path)) => match external_tasks::tasks_dir(dir, &repo) {
                Ok(tasks) => Self::stored(&tasks, id),
                Err(_) => Self { home: path, unregistered: None, id },
            },
        })
    }
}

/// The ID in `<repo>:<ID>` or `<ID>`.
fn plain_id(raw: &str) -> Option<TaskId> {
    match external_tasks::parse(raw) {
        Some((_, id)) => TaskId::parse(&id).ok(),
        None => TaskId::parse(raw.trim()).ok(),
    }
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// `dir` and its sibling workspaces. A registered path without `.tasks` may
/// be a checkout, and the folders beside it are other repos.
fn roots(dir: &Path) -> Vec<PathBuf> {
    if dir.ends_with(".tasks") { StorageLocator::candidate_task_roots(dir) } else { vec![canonical(dir)] }
}

/// The folders of `dir` that hold the ID's project, in any letter case, and
/// whether in this one.
fn holding(dir: &Path, id: &TaskId) -> Vec<(PathBuf, bool)> {
    let prefix = id.project.to_lowercase();
    let held = |root: PathBuf| {
        let names: Vec<String> = list_visible_subdirs(&root).into_iter().map(|(name, _)| name).filter(|name| name.to_lowercase() == prefix).collect();
        (!names.is_empty()).then(|| (root, names.contains(&id.project)))
    };
    roots(dir).into_iter().filter_map(held).collect()
}

/// The one folder with the ID's project among the repos registered in `root`:
/// one that spells it this way wins over other letter cases.
fn only_repo_with(root: &Path, id: &TaskId) -> Option<PathBuf> {
    let mut holders: Vec<(PathBuf, bool)> =
        external_tasks::registry(root).into_keys().filter_map(|name| external_tasks::tasks_dir(root, &name).ok()).flat_map(|dir| holding(&dir, id)).collect();
    holders.sort();
    holders.dedup();
    if holders.iter().any(|(_, exact)| *exact) {
        holders.retain(|(_, exact)| *exact);
    }
    if holders.len() == 1 { holders.pop().map(|(dir, _)| dir) } else { None }
}
