use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::RwLock;

#[derive(Debug, Clone)]
pub struct TasksDirectoryResolver {
    pub path: PathBuf,
    pub source: TasksDirectorySource,
}

#[derive(Debug, Clone)]
pub enum TasksDirectorySource {
    CommandLineFlag,
    FoundInParent(PathBuf), // The parent directory where it was found
    /// `LOTAR_TASKS_DIR` is one folder name, found here or in a parent.
    NamedByVariable,
    /// The command runs in a linked git worktree without a tasks folder of
    /// its own, so this is its main checkout's (DEV-2216).
    MainCheckout,
    CurrentDirectory,
}

/// What to do when `--tasks-dir` or `LOTAR_TASKS_DIR` names a folder that doesn't exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingTasksDir {
    /// Create it: the command may start a workspace there.
    Create,
    /// Answer the path and create nothing: the caller handles a missing folder.
    Keep,
    /// An error: the command needs a workspace that exists (DEV-2204).
    Refuse,
}

impl MissingTasksDir {
    fn apply(self, path: &Path, source: &str) -> Result<(), String> {
        let problem = match (self, fs::metadata(path)) {
            (Self::Create, Err(_)) => {
                return fs::create_dir_all(path).map_err(|e| format!("Failed to create tasks directory from {source} {}: {e}", path.display()));
            }
            (Self::Create | Self::Keep, _) => return Ok(()),
            (Self::Refuse, Ok(found)) if found.is_dir() => return Ok(()),
            (Self::Refuse, Ok(_)) => "is not a folder".to_string(),
            (Self::Refuse, Err(e)) if e.kind() == std::io::ErrorKind::NotFound => "does not exist".to_string(),
            (Self::Refuse, Err(e)) => format!("can't be read: {e}"),
        };
        Err(format!(
            "Tasks folder {} {problem} (from {source}); nothing was created. Check the path, or start a workspace there with `lotar init`.",
            path.display()
        ))
    }
}

impl TasksDirectoryResolver {
    /// Resolve the tasks directory based on command line args, environment, config, and discovery
    pub fn resolve(explicit_path: Option<&str>, global_config_tasks_folder: Option<&str>) -> Result<Self, String> {
        Self::resolve_internal(explicit_path, global_config_tasks_folder, None, MissingTasksDir::Create)
    }

    /// Resolve existing workspace context without creating explicit or
    /// environment-selected directories. Inspection callers decide how to report
    /// an absent workspace rather than initializing it as a side effect.
    pub fn resolve_read_only(explicit_path: Option<&str>, global_config_tasks_folder: Option<&str>) -> Result<Self, String> {
        Self::resolve_internal(explicit_path, global_config_tasks_folder, None, MissingTasksDir::Keep)
    }

    /// The tasks directory of a command, which settles what a missing one means.
    pub fn resolve_for(explicit_path: Option<&str>, missing: MissingTasksDir) -> Result<Self, String> {
        Self::resolve_internal(explicit_path, None, None, missing)
    }

    /// The workspace the command would use without the refused path: the one
    /// `LOTAR_TASKS_DIR` names when `--tasks-dir` was wrong, else the one of
    /// the folder it runs in.
    pub fn without_refused_path(explicit_path: Option<&str>) -> Result<Self, String> {
        if explicit_path.is_some()
            && let Ok(resolved) = Self::resolve_for(None, MissingTasksDir::Refuse)
        {
            return Ok(resolved);
        }
        Self::discover(None, &None)
    }

    /// Internal resolve with optional home config override (used in tests)
    #[expect(clippy::needless_pass_by_value, reason = "the caller hands this value over and does not use it afterwards")]
    fn resolve_internal(
        explicit_path: Option<&str>,
        global_config_tasks_folder: Option<&str>,
        home_config_override: Option<PathBuf>,
        missing: MissingTasksDir,
    ) -> Result<Self, String> {
        // 1. Command line flag takes highest priority
        if let Some(path) = explicit_path {
            let path_buf = absolute_from_cwd(PathBuf::from(path))?;
            missing.apply(&path_buf, "--tasks-dir")?;
            return Ok(TasksDirectoryResolver { path: path_buf, source: TasksDirectorySource::CommandLineFlag });
        }

        // 2. Environment variable LOTAR_TASKS_DIR takes precedence unless env-based
        // resolution is explicitly disabled for the current process.
        let test_env = crate::env::is_one(crate::env::TEST_MODE) || crate::env::is_one("LOTAR_IGNORE_ENV_TASKS_DIR");
        if !test_env
            && let Ok(env_path) = env::var("LOTAR_TASKS_DIR")
            && !env_path.trim().is_empty()
        {
            let path_buf = PathBuf::from(env_path.trim());

            // One folder name (`.tasks`, `./.tasks`) is searched in the parents
            // first; a longer path names one place only.
            if let Some(name) = single_folder_name(&path_buf)
                && let Some((found_path, _)) = Self::find_tasks_folder_in_parents(name)?
            {
                return Ok(TasksDirectoryResolver { path: found_path, source: TasksDirectorySource::NamedByVariable });
            }

            // No such directory in the parents: the path as it is given
            let path_buf = absolute_from_cwd(path_buf)?;

            // An agent job (or a `run` rule) sets the variable to its own
            // workspace. A command run in another repository's checkout files
            // into that repository's tasks folder instead (DEV-979).
            if let Some(found) = Self::other_workspace_than_job(&path_buf, &home_config_override, global_config_tasks_folder)? {
                return Ok(found);
            }
            missing.apply(&path_buf, "LOTAR_TASKS_DIR")?;
            return Ok(TasksDirectoryResolver {
                path: path_buf,
                source: TasksDirectorySource::CommandLineFlag, // Treat env var like CLI
            });
        }

        Self::discover(global_config_tasks_folder, &home_config_override)
    }

    /// The tasks directory of the folder the command runs in. Creates nothing.
    fn discover(global_config_tasks_folder: Option<&str>, home_config_override: &Option<PathBuf>) -> Result<Self, String> {
        // 3. Load home config to get tasks folder preference
        let home_tasks_folder = Self::get_home_config_tasks_folder(home_config_override)?;

        // 4. Determine the folder name to search for (home config takes precedence over parameter)
        let folder_name = Self::get_tasks_folder_name(home_tasks_folder.as_deref().or(global_config_tasks_folder));

        // 5. Search parent directories for an existing tasks folder matching the configured name
        if let Some((found_path, parent_dir)) = Self::find_tasks_folder_in_parents(&folder_name)? {
            // Only adopt a parent tasks folder if it looks initialized (has a config.yml)
            let candidate_config = found_path.join("config.yml");
            if candidate_config.exists() {
                return Ok(TasksDirectoryResolver { path: found_path, source: TasksDirectorySource::FoundInParent(parent_dir) });
            }
        }

        // 6. A linked git worktree without one: its main checkout's
        if let Some(found) = MainCheckoutTasks::find(&folder_name)? {
            let path = found.tasks_dir.clone();
            *MAIN_CHECKOUT_TASKS.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(found);
            return Ok(TasksDirectoryResolver { path, source: TasksDirectorySource::MainCheckout });
        }

        // 7. Default to current directory + folder name
        let current_dir = env::current_dir().map_err(|e| format!("Failed to get current directory: {}", e))?;
        let tasks_path = current_dir.join(&folder_name);

        Ok(TasksDirectoryResolver { path: tasks_path, source: TasksDirectorySource::CurrentDirectory })
    }

    /// The initialized tasks folder of the folder the command runs in, when
    /// `LOTAR_TASKS_DIR` is the one lotar set for a job or a `run` rule
    /// (`LOTAR_WORKSPACE_ROOT` is its parent) and that folder belongs to
    /// another git repository. A worktree of the job's repository keeps the
    /// variable's folder, so a job in its worktree still updates the main
    /// checkout's tickets.
    fn other_workspace_than_job(
        env_tasks_dir: &Path,
        home_config_override: &Option<PathBuf>,
        global_config_tasks_folder: Option<&str>,
    ) -> Result<Option<Self>, String> {
        let Ok(workspace_root) = env::var("LOTAR_WORKSPACE_ROOT") else {
            return Ok(None);
        };
        if workspace_root.trim().is_empty() || env_tasks_dir.parent() != Some(Path::new(workspace_root.trim())) {
            return Ok(None);
        }
        let home_tasks_folder = Self::get_home_config_tasks_folder(home_config_override)?;
        let folder_name = Self::get_tasks_folder_name(home_tasks_folder.as_deref().or(global_config_tasks_folder));
        let Some((found_path, parent_dir)) = Self::find_tasks_folder_in_parents(&folder_name)? else {
            return Ok(None);
        };
        if !found_path.join("config.yml").exists() {
            return Ok(None);
        }
        let canonical = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if canonical(&found_path) == canonical(env_tasks_dir) {
            return Ok(None);
        }
        if let (Some(found_repo), Some(job_repo)) = (git_common_dir(&parent_dir), git_common_dir(Path::new(workspace_root.trim())))
            && found_repo == job_repo
        {
            return Ok(None);
        }
        Ok(Some(TasksDirectoryResolver { path: found_path, source: TasksDirectorySource::FoundInParent(parent_dir) }))
    }

    /// Get the tasks folder name from config or fallback default
    fn get_tasks_folder_name(global_config_tasks_folder: Option<&str>) -> String {
        // 1. Global config setting
        if let Some(config_folder) = global_config_tasks_folder
            && !config_folder.trim().is_empty()
        {
            return config_folder.to_owned();
        }

        // 2. Default
        String::from(".tasks")
    }

    /// Read tasks folder preference from home configuration if available
    pub fn get_home_config_tasks_folder(home_config_override: &Option<PathBuf>) -> Result<Option<String>, String> {
        // In test environments, ignore the user's home config to keep behavior deterministic.
        if !crate::config::persistence::home_config_honored() {
            return Ok(None);
        }

        let home_config_path = match home_config_override {
            Some(override_path) => override_path.clone(),
            None => Self::get_default_home_config_path()?,
        };

        if !home_config_path.exists() {
            return Ok(None);
        }

        // Read it with the YAML loader: the old line parser cut `C:\\work`
        // at the colon and kept trailing comments (DEV-265).
        let Ok(content) = fs::read_to_string(&home_config_path) else {
            return Ok(None); // Ignore read errors for home config
        };
        Ok(tasks_folder_from_yaml(&content))
    }

    /// The home configuration file: `~/.lotar` on every platform
    /// (`%USERPROFILE%\\.lotar` on Windows), the same file every other
    /// setting is read from (DEV-265).
    pub fn get_default_home_config_path() -> Result<PathBuf, String> {
        crate::utils::paths::home_config_path().ok_or_else(|| "Unable to determine home directory".to_string())
    }

    /// Makes every later [`Self::resolve`] without a path in this process, and
    /// in the ones it starts, answer this folder. Call it before other threads run.
    pub fn pin_for_process(&self) -> Result<(), String> {
        let tasks_dir = self.absolute_path()?;
        // SAFETY: servers call this while they start, before their threads read the environment.
        unsafe {
            env::set_var("LOTAR_TASKS_DIR", tasks_dir);
            // The folder is settled: the repository the process runs in must
            // not win over it as over a job's variable (DEV-979).
            env::remove_var("LOTAR_WORKSPACE_ROOT");
        }
        Ok(())
    }

    pub fn absolute_path(&self) -> Result<PathBuf, String> {
        if self.path.is_absolute() {
            return Ok(self.path.clone());
        }

        let current_dir = env::current_dir().map_err(|e| format!("Failed to get current directory: {}", e))?;
        Ok(current_dir.join(&self.path))
    }

    /// The main checkout's folder in the place of this one, when this one was
    /// found in a linked worktree and not chosen by an option or variable
    /// (DEV-2599). It may not exist.
    pub fn main_checkout_counterpart(&self) -> Option<PathBuf> {
        let TasksDirectorySource::FoundInParent(holder) = &self.source else {
            return None;
        };
        let (top, main_top) = linked_worktree(holder)?;
        let holder = holder.canonicalize().ok()?;
        Some(main_top.join(holder.strip_prefix(top).ok()?).join(self.path.file_name()?))
    }

    /// Search up the directory tree for a tasks folder
    fn find_tasks_folder_in_parents(folder_name: &str) -> Result<Option<(PathBuf, PathBuf)>, String> {
        let mut current_dir = env::current_dir().map_err(|e| format!("Failed to get current directory: {}", e))?;

        let temp_boundary = test_boundary(&current_dir);
        let start_dir = current_dir.clone();
        let home_dir = dirs::home_dir().map(|home| home.canonicalize().unwrap_or(home));
        loop {
            let tasks_path = current_dir.join(folder_name);
            // A `.tasks` directly in the home folder only counts when the
            // command runs there; otherwise it would capture every new
            // project below home (DEV-267).
            let is_home_from_below =
                current_dir != start_dir && home_dir.as_deref().is_some_and(|home| current_dir.canonicalize().unwrap_or_else(|_| current_dir.clone()) == home);
            if tasks_path.exists() && tasks_path.is_dir() && !is_home_from_below {
                return Ok(Some((tasks_path, current_dir)));
            }

            // Never leave the git repository the command runs in: a nested
            // or new repository gets its own workspace (DEV-267).
            if current_dir.join(".git").exists() {
                break;
            }

            // Move up one directory
            match current_dir.parent() {
                Some(parent) => current_dir = parent.to_path_buf(),
                None => break, // Reached filesystem root
            }

            // Stop if we've moved outside the temp boundary during tests
            if let Some(boundary) = &temp_boundary
                && !current_dir.starts_with(boundary)
            {
                break;
            }

            // Safety check: don't go above home directory
            if let Ok(home_dir) = env::var("HOME")
                && current_dir == PathBuf::from(home_dir).parent().unwrap_or(Path::new("/"))
            {
                break;
            }
        }

        Ok(None)
    }
}

/// The folder a search from `start` must not leave while tests run: the
/// nearest temp folder, `start` itself or one above it. Tests keep theirs in
/// the checkout's `target/tmp`, below its real tickets (DEV-2239).
fn test_boundary(start: &Path) -> Option<PathBuf> {
    let is_temp = |dir: &&Path| dir.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with(".tmp") || name.starts_with("tmp."));
    crate::env::test_mode().then(|| start.ancestors().find(is_temp).map(Path::to_path_buf)).flatten()
}

/// The main checkout's tasks folder, used in a linked worktree that has none.
#[derive(Debug, Clone)]
struct MainCheckoutTasks {
    tasks_dir: PathBuf,
    /// The worktree's folder in the place of the one that holds `tasks_dir`.
    code_dir: PathBuf,
}

/// The one this process works on: its tickets are the main checkout's, its
/// code is the worktree's.
static MAIN_CHECKOUT_TASKS: RwLock<Option<MainCheckoutTasks>> = RwLock::new(None);

impl MainCheckoutTasks {
    /// The nearest initialized `folder_name` in the main checkout, from the
    /// folder that corresponds to the current one up to its top.
    fn find(folder_name: &str) -> Result<Option<Self>, String> {
        let current_dir = env::current_dir().map_err(|e| format!("Failed to get current directory: {}", e))?;
        let Some((top, main_top)) = linked_worktree(&current_dir) else {
            return Ok(None);
        };
        let current_dir = current_dir.canonicalize().unwrap_or(current_dir);
        let home_dir = dirs::home_dir().map(|home| home.canonicalize().unwrap_or(home));
        let temp_boundary = test_boundary(&current_dir);
        let in_reach = |dir: &&Path| dir.starts_with(&top) && temp_boundary.as_ref().is_none_or(|boundary| dir.starts_with(boundary));
        Ok(current_dir.ancestors().take_while(in_reach).find_map(|code_dir| {
            let holder = main_top.join(code_dir.strip_prefix(&top).ok()?);
            let tasks_dir = holder.join(folder_name);
            // One directly in the home folder counts only there (DEV-267).
            let found = tasks_dir.join("config.yml").exists() && home_dir.as_ref() != Some(&holder);
            found.then(|| Self { tasks_dir, code_dir: code_dir.to_path_buf() })
        }))
    }

    /// Set when `tasks_dir` is the main checkout's and the command runs in a worktree.
    fn in_use(tasks_dir: &Path) -> Option<Self> {
        let used = MAIN_CHECKOUT_TASKS.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone()?;
        let same = used.tasks_dir == tasks_dir || tasks_dir.canonicalize().is_ok_and(|dir| used.tasks_dir.canonicalize().is_ok_and(|used| used == dir));
        same.then_some(used)
    }
}

/// The folder whose code the tickets in `tasks_dir` are about: the one that
/// holds it, or the worktree's when its main checkout's tasks folder is used.
pub fn code_dir(tasks_dir: &Path) -> Option<PathBuf> {
    worktree_code_dir(tasks_dir).or_else(|| tasks_dir.parent().map(Path::to_path_buf))
}

/// [`code_dir`] when it isn't the folder that holds `tasks_dir`: the command
/// runs in a worktree and `tasks_dir` is its main checkout's.
pub fn worktree_code_dir(tasks_dir: &Path) -> Option<PathBuf> {
    MainCheckoutTasks::in_use(tasks_dir).map(|used| used.code_dir)
}

/// The checkout of [`code_dir`]: its branch and files are the ones to read.
pub fn code_repo_root(tasks_dir: &Path) -> Option<PathBuf> {
    crate::utils::git::find_repo_root(&worktree_code_dir(tasks_dir).unwrap_or_else(|| tasks_dir.to_path_buf()))
}

/// The top of the main checkout when this process uses its tasks folder from a worktree.
pub fn main_checkout_in_use() -> Option<PathBuf> {
    let used = MAIN_CHECKOUT_TASKS.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone()?;
    crate::utils::git::find_repo_root(used.tasks_dir.parent()?)
}

// inline tests moved to tests/workspace_unit_test.rs (subset; env/cwd heavy tests remain elsewhere)

/// The name in a relative path of one folder, with or without `./`.
fn single_folder_name(path: &Path) -> Option<&str> {
    let mut parts = path.components().filter(|part| *part != Component::CurDir);
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(name)), None) => name.to_str(),
        _ => None,
    }
}

/// A relative tasks dir joined to the working folder: `.tasks` has the empty
/// path as its parent, which callers use as the workspace root (DEV-822).
fn absolute_from_cwd(path: PathBuf) -> Result<PathBuf, String> {
    if path.is_absolute() {
        return Ok(path);
    }
    let current_dir = env::current_dir().map_err(|e| format!("Failed to get current directory: {}", e))?;
    Ok(current_dir.join(path))
}

/// The canonical git directory shared by all worktrees of the repository
/// that holds `start`: `.git` itself, or for a worktree (a `.git` file) the
/// directory its `commondir` names. `None` outside a repository.
pub fn git_common_dir(start: &Path) -> Option<PathBuf> {
    let dot_git = start.ancestors().map(|dir| dir.join(".git")).find(|candidate| candidate.exists())?;
    if dot_git.is_dir() {
        return dot_git.canonicalize().ok();
    }
    let content = fs::read_to_string(&dot_git).ok()?;
    let git_dir = dot_git.parent()?.join(content.trim().strip_prefix("gitdir:")?.trim());
    let common = match fs::read_to_string(git_dir.join("commondir")) {
        Ok(relative) => git_dir.join(relative.trim()),
        Err(_) => git_dir,
    };
    common.canonicalize().ok()
}

/// The top folder of the linked git worktree that holds `start` and of its
/// main checkout, both canonical; `None` in a main checkout, outside a
/// repository, for a bare one, or when the main checkout is gone.
pub fn linked_worktree(start: &Path) -> Option<(PathBuf, PathBuf)> {
    let start = start.canonicalize().ok()?;
    let top = start.ancestors().find(|dir| dir.join(".git").exists())?;
    if top.join(".git").is_dir() {
        return None;
    }
    // A submodule and a repository with its git directory elsewhere also have
    // a `.git` file, but no `commondir`.
    let (git_dir, _) = crate::utils::git::metadata_dirs(&top.join(".git"))?;
    let common = git_common_dir(top)?;
    if !git_dir.join("commondir").exists() || is_bare(&common) {
        return None;
    }
    let main = common.parent().filter(|main| common.ends_with(".git") && *main != top)?;
    Some((top.to_path_buf(), main.to_path_buf()))
}

/// Whether the git directory's config says that it has no checkout. With
/// `extensions.worktreeConfig` the setting is in `config.worktree`.
fn is_bare(git_dir: &Path) -> bool {
    let mut in_core = false;
    let mut bare = false;
    let config: String = ["config", "config.worktree"].iter().filter_map(|name| fs::read_to_string(git_dir.join(name)).ok()).collect();
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            in_core = line.to_ascii_lowercase().starts_with("[core]");
        } else if in_core
            && let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("bare")
        {
            bare = value.trim().eq_ignore_ascii_case("true");
        }
    }
    bare
}

/// `tasks_folder` from a home config file's YAML.
fn tasks_folder_from_yaml(content: &str) -> Option<String> {
    let value = crate::utils::yaml::from_str::<serde_yaml_ng::Value>(content).ok()?;
    value.get("tasks_folder").and_then(|v| v.as_str()).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string)
}

#[cfg(test)]
mod home_tasks_folder_tests {
    use super::tasks_folder_from_yaml;

    #[test]
    fn tasks_folder_is_read_with_the_yaml_loader() {
        // DEV-265: the line parser split on ':' and kept comments.
        assert_eq!(tasks_folder_from_yaml("tasks_folder: 'C:\\work\\tasks' # mine\n").as_deref(), Some("C:\\work\\tasks"));
        assert_eq!(tasks_folder_from_yaml("default:\n  project: A\ntasks_folder: .issues\n").as_deref(), Some(".issues"));
        assert_eq!(tasks_folder_from_yaml("tasks_folder: ''\n"), None);
        assert_eq!(tasks_folder_from_yaml("not: [valid"), None);
    }
}
