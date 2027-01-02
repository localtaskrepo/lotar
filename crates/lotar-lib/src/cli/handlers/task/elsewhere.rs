//! Tickets of another registered repo, named by their ID (DEV-1542): the
//! commands that only read open them there, all others name the folder to use.

use crate::cli::project::ProjectResolver;
use crate::errors::LoTaRResult;
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::external_tasks;
use crate::storage::TaskId;
use crate::storage::identity::{NumberScope, is_bare_number, resolve_number};
use crate::workspace::{TasksDirectoryResolver, TasksDirectorySource};
use std::path::{Component, Path, PathBuf};

/// The ticket a reading command shows, and the tasks folder that holds it.
pub struct ReadTarget {
    pub id: String,
    pub resolver: TasksDirectoryResolver,
    /// The registered repo, `None` for this tasks folder.
    repo: Option<String>,
}

impl ReadTarget {
    /// `raw` in this folder, or in the registered repo that `<repo>:<ID>`
    /// or a project found only there names.
    pub fn find(raw: &str, resolver: &TasksDirectoryResolver) -> LoTaRResult<Self> {
        let Some((repo, id)) = repo_and_id(raw, &resolver.path) else {
            return Ok(Self { id: raw.to_string(), resolver: resolver.clone(), repo: None });
        };
        let path = external_tasks::tasks_dir(&resolver.path, &repo).map_err(|reason| format!("Task '{raw}' not found: {reason}"))?;
        let path = without_parent_steps(path);
        Ok(Self { id, resolver: TasksDirectoryResolver { path, source: TasksDirectorySource::CommandLineFlag }, repo: Some(repo) })
    }

    /// An error when `raw` could mean a ticket of several registered repos:
    /// for a command that doesn't fail when the ticket is missing (DEV-1729).
    pub fn find_unambiguous(raw: &str, resolver: &TasksDirectoryResolver) -> LoTaRResult<Self> {
        let target = Self::find(raw, resolver)?;
        match target.repo.is_none().then(|| refusal(raw, &resolver.path)).flatten() {
            Some(error) => Err(error.into()),
            None => Ok(target),
        }
    }

    /// Text output starts with where a ticket of another repo came from.
    pub fn announce(&self, renderer: &OutputRenderer) {
        if let (Some(repo), OutputFormat::Text) = (&self.repo, &renderer.format) {
            renderer.emit_raw_stdout(format_args!("From repo {repo}: {}", self.resolver.path.display()));
        }
    }

    /// `error` of a failed lookup, with the other repo it looked in or the
    /// several it could mean.
    pub fn explain(&self, error: String) -> String {
        match &self.repo {
            Some(repo) => format!("{error} (in repo {repo}: {})", self.resolver.path.display()),
            None => refusal(&self.id, &self.resolver.path).unwrap_or(error),
        }
    }
}

/// `path` without the `..` of a relative `repos` entry (`../other`): job logs
/// are never read through one (DEV-1729). The folder's own name stays, so a
/// linked `.tasks` keeps the workspace it is in.
fn without_parent_steps(path: PathBuf) -> PathBuf {
    if !path.components().any(|part| part == Component::ParentDir) {
        return path;
    }
    let resolved = match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => parent.canonicalize().map(|parent| parent.join(name)),
        _ => path.canonicalize(),
    };
    resolved.unwrap_or(path)
}

fn repo_and_id(raw: &str, local_root: &Path) -> Option<(String, String)> {
    external_tasks::parse(raw).or_else(|| external_tasks::parse(&external_tasks::qualify(local_root, raw)?))
}

/// Why `raw` can't be used from this folder when it names a ticket of
/// another registered repo; `None` when it names none.
pub fn refusal(raw: &str, local_root: &Path) -> Option<String> {
    if let Some((repo, id)) = repo_and_id(raw, local_root) {
        return Some(match external_tasks::tasks_dir(local_root, &repo) {
            Ok(path) => format!(
                "Task '{raw}' not found here: {id} belongs to repo {repo}; use --tasks-dir {}",
                crate::cli::handlers::trust::quote_word(&path.to_string_lossy())
            ),
            Err(reason) => format!("Task '{raw}' not found: {reason}"),
        });
    }
    let repos = external_tasks::candidates(local_root, raw);
    let first = repos.first()?;
    Some(format!("Task '{raw}' not found here: its project is in several registered repos ({}); name one, such as {first}:{raw}", repos.join(", ")))
}

/// `error` of a failed lookup of `raw`, with the main checkout's tasks folder
/// when the command runs in a worktree and only that folder has the ticket
/// (DEV-2599). Reads no config there, whose problems would be a second error.
pub fn or_in_main_checkout(error: String, raw: &str, project: Option<&str>, resolver: &TasksDirectoryResolver) -> String {
    let Some(main) = resolver.main_checkout_counterpart().filter(|path| path.is_dir()) else {
        return error;
    };
    let Ok(local) = ProjectResolver::new(resolver) else {
        return error;
    };
    let searched = project.map_or_else(|| local.preview_default_project(), |name| local.resolve_project_name_to_prefix(name));
    let scope = if project.is_some() { NumberScope::Only(&searched) } else { NumberScope::Prefer(&searched) };
    match (stored_id(raw, scope, &resolver.path), stored_id(raw, scope, &main)) {
        (None, Some(id)) => {
            format!("{error}. The main checkout has {id}: use --tasks-dir {}", crate::cli::handlers::trust::quote_word(&main.to_string_lossy()))
        }
        _ => error,
    }
}

/// The ID today of the ticket that `raw` names in the tasks folder `root`.
fn stored_id(raw: &str, scope: NumberScope, root: &Path) -> Option<String> {
    let id = if is_bare_number(raw) { resolve_number(root, raw, scope).ok()? } else { crate::storage::moves::current_id(root, raw) };
    let found = TaskId::parse(&id).ok()?.locate(root);
    (!found.is_empty()).then_some(id)
}

/// The arguments that name tickets, by their clap ID: the ticket a command is
/// about before the ones it is linked to or placed by.
const TICKET_ARGS: [&str; 19] = [
    "id",
    "ids",
    "ticket",
    "task",
    "task_id",
    "items",
    "issue_ids",
    "root",
    "query",
    "target",
    "targets",
    "before",
    "after",
    "depends_on",
    "blocks",
    "related",
    "parent",
    "fixes",
    "duplicate_of",
];

/// Which tasks folder holds the ticket that the parsed command names, for one
/// whose own folder is missing (DEV-2204): `root` or a repo registered there.
/// `None` without a ticket ID, or when nobody has its project.
pub fn holder_of_named_ticket(command: &clap::ArgMatches, root: &Path) -> Option<String> {
    let levels: Vec<_> = std::iter::successors(Some(command), |level| level.subcommand().map(|(_, below)| below)).collect();
    let id = TICKET_ARGS
        .iter()
        .flat_map(|arg| levels.iter().filter_map(|level| level.try_get_raw(arg).ok().flatten()).flatten())
        .filter_map(|value| value.to_str())
        .flat_map(crate::utils::tags::split_tag_list)
        .find(|value| external_tasks::parse(value).is_some() || TaskId::parse(value).is_ok())?;
    if external_tasks::is_local_id(root, id) {
        return Some(format!("{id} belongs to {0}; use --tasks-dir {0}", crate::cli::handlers::trust::quote_word(&root.to_string_lossy())));
    }
    refusal(id, root)
}
