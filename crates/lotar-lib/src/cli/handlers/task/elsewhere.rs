//! Tickets of another registered repo, named by their ID (DEV-1542): the
//! commands that only read open them there, all others name the folder to use.

use crate::errors::LoTaRResult;
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::external_tasks;
use crate::workspace::{TasksDirectoryResolver, TasksDirectorySource};
use std::path::Path;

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
        Ok(Self { id, resolver: TasksDirectoryResolver { path, source: TasksDirectorySource::CommandLineFlag }, repo: Some(repo) })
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
