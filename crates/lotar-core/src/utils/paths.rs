use std::path::{Component, Path, PathBuf};

/// Return the tasks root directory path from a base directory (usually cwd)
pub fn tasks_root_from(base: &Path) -> PathBuf {
    base.join(".tasks")
}

/// Return the project directory path under a tasks root
pub fn project_dir(tasks_root: &Path, project_prefix: &str) -> PathBuf {
    tasks_root.join(project_prefix)
}

/// Return the path to a project config.yml under a tasks root
pub fn project_config_path(tasks_root: &Path, project_prefix: &str) -> PathBuf {
    project_dir(tasks_root, project_prefix).join("config.yml")
}

/// Return the path to the global config.yml under a tasks root
pub fn global_config_path(tasks_root: &Path) -> PathBuf {
    tasks_root.join("config.yml")
}

/// The home config file in the user's home folder (`%USERPROFILE%` on
/// Windows), the same file on every platform (DEV-265).
pub fn home_config_path() -> Option<PathBuf> {
    dirs::home_dir().map(|home| home.join(".lotar"))
}

/// Return the path to the global automation.yml under a tasks root
pub fn global_automation_path(tasks_root: &Path) -> PathBuf {
    tasks_root.join("automation.yml")
}

/// Return the path to a project automation.yml under a tasks root
pub fn project_automation_path(tasks_root: &Path, project_prefix: &str) -> PathBuf {
    project_dir(tasks_root, project_prefix).join("automation.yml")
}

/// Why a folder setting such as `attachments.dir` can't be used: a relative
/// path resolves under the tasks directory and may not leave it (DEV-1969).
pub fn dir_setting_problem(raw: &str) -> Option<&'static str> {
    let path = Path::new(raw.trim());
    (!path.is_absolute() && path.components().any(|part| part == Component::ParentDir))
        .then_some("a relative path cannot contain '..': use an absolute path or a folder inside the tasks directory")
}

/// The folder that the setting `field` names: absolute, or under `tasks_dir`.
pub fn dir_setting_path(tasks_dir: &Path, field: &str, raw: &str) -> Result<PathBuf, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(format!("{field} cannot be empty"));
    }
    match dir_setting_problem(raw) {
        Some(problem) => Err(format!("{field}: {problem}")),
        None => Ok(tasks_dir.join(raw)),
    }
}

/// Try to produce a path string relative to the git repo root, else to cwd, else absolute.
pub fn repo_relative_display(path: &Path) -> String {
    let repo_rel = path.parent().and_then(crate::utils::git::find_repo_root).and_then(|root| path.strip_prefix(&root).ok()).map(|p| p.to_path_buf());
    if let Some(rel) = repo_rel {
        return rel.display().to_string();
    }
    if let Ok(cwd) = std::env::current_dir()
        && let Ok(rel) = path.strip_prefix(&cwd)
    {
        return rel.display().to_string();
    }
    path.display().to_string()
}

/// The repositories whose roots the code references of a scan count from
/// (DEV-2392, DEV-2396). Naming a file and finding it again use the same ones.
pub struct ScanRoots {
    /// Where references are looked up; the first that has the file counts.
    roots: Vec<PathBuf>,
    /// Names files outside `roots`. A reference may name a file there, but a
    /// scan only leaves such a reference alone. Only a repository that the
    /// tasks' references may count from belongs here (DEV-2400).
    naming_only: Option<PathBuf>,
    /// The folder that holds the tasks when they are in no repository
    /// (DEV-2399). Files in repositories outside `roots` count from it. With
    /// `roots`, a scan only leaves such a reference alone.
    tasks_folder: Option<PathBuf>,
    /// References may also count from the working folder.
    working_folder: bool,
}

impl ScanRoots {
    /// For a command: the repository it runs in, unless the tasks belong to
    /// one inside that; outside any repository, the one of the tasks.
    pub fn for_command(tasks_dir: &Path) -> Self {
        let working = working_repo();
        let tasks = crate::workspace::code_repo_root(tasks_dir);
        let working_folder = working.is_none();
        let tasks_folder = if tasks.is_none() { folder_of_tasks(tasks_dir) } else { None };
        let (roots, naming_only) = match (working, tasks) {
            (Some(working), Some(tasks)) if is_inside(&tasks, &working) => (vec![tasks, working], None),
            (Some(working), tasks) => (vec![working], tasks),
            (None, tasks) => (tasks.into_iter().collect(), None),
        };
        Self { roots, naming_only, tasks_folder, working_folder }
    }

    /// For a server: the repository of the project's tasks. The folder the
    /// server runs in may belong to another project, so its repository never
    /// counts (DEV-2400).
    pub fn for_project(tasks_dir: &Path) -> Self {
        let roots: Vec<PathBuf> = crate::workspace::code_repo_root(tasks_dir).into_iter().collect();
        let tasks_folder = if roots.is_empty() { folder_of_tasks(tasks_dir) } else { None };
        Self { working_folder: roots.is_empty(), roots, naming_only: None, tasks_folder }
    }

    /// The path of a scanned file in code references, findings and titles. A
    /// file in no repository keeps a relative path as given. A file whose path
    /// would name another one counts from the first root, with `..`.
    pub fn display(&self, path: &Path) -> String {
        let name = self.relative(path).or_else(|| self.in_other_repository(path));
        let name = name.map_or_else(|| repo_relative_display(path), |name| name.display().to_string());
        self.distinct(path, &name).unwrap_or(name)
    }

    /// The path of a file in a repository that is none of these (DEV-2401). It
    /// counts from the place of the tasks, where every scan of them looks, or
    /// from the first root when that path would name another file. A path that
    /// doesn't lead to the file from both is no use: then it is absolute.
    fn in_other_repository(&self, path: &Path) -> Option<PathBuf> {
        let file = std::fs::canonicalize(path).ok()?;
        crate::utils::git::find_repo_root(&file)?;
        let bases = || self.naming_only.iter().chain(&self.tasks_folder).chain(self.roots.first());
        let is_file = |place: PathBuf| std::fs::canonicalize(place).is_ok_and(|found| found == file);
        let names_file = |name: &PathBuf| {
            let found = self.places(&name.to_string_lossy()).into_iter().find(|place| place.exists());
            found.is_some_and(is_file) && bases().next().is_some_and(|tasks| is_file(tasks.join(name)))
        };
        let mut names = bases().filter_map(|base| path_from(&std::fs::canonicalize(base).ok()?, &file));
        Some(names.find(names_file).unwrap_or_else(|| file.clone()))
    }

    /// The path from the first root to a file outside it that references are
    /// looked up for, when they would not find it as `name`.
    fn distinct(&self, path: &Path, name: &str) -> Option<String> {
        let (first, later) = self.roots.split_first()?;
        let file = std::fs::canonicalize(path).ok()?;
        let looked_up = self.working_folder || later.iter().any(|root| crate::utils::git::repo_relative_path(root, &file).is_some());
        if !looked_up || crate::utils::git::repo_relative_path(first, &file).is_some() {
            return None;
        }
        let found = self.candidates(name).into_iter().find(|candidate| candidate.exists());
        if found.and_then(|found| std::fs::canonicalize(found).ok()).as_ref() == Some(&file) {
            return None;
        }
        // Another Windows drive has no relative path.
        let relative = path_from(&std::fs::canonicalize(first).ok()?, &file).unwrap_or(file);
        Some(relative.display().to_string())
    }

    fn relative(&self, path: &Path) -> Option<PathBuf> {
        let given = std::env::current_dir().ok()?.join(path);
        let file = without_dots_on_disk(&given)?;
        let in_repository = || crate::utils::git::find_repo_root(&file).is_some();
        let folder = self.counting_folder().filter(|_| in_repository());
        self.roots.iter().chain(folder).chain(&self.naming_only).find_map(|root| crate::utils::git::repo_relative_path(root, &file))
    }

    /// The tasks' folder when references are looked up from it.
    fn counting_folder(&self) -> Option<&PathBuf> {
        self.tasks_folder.as_ref().filter(|_| self.roots.is_empty())
    }

    /// The repositories references are looked up in.
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// The files the path of a reference may name, the likeliest first.
    pub fn candidates(&self, reference: &str) -> Vec<PathBuf> {
        let working = self.working_folder.then(|| PathBuf::from(reference));
        let folder = self.counting_folder().map(|folder| folder.join(reference));
        self.roots.iter().map(|root| root.join(reference)).chain(working).chain(folder).collect()
    }

    /// The file the path of a reference names in the repository that only
    /// names files, else in the tasks' folder.
    pub fn named_elsewhere(&self, reference: &str) -> Option<PathBuf> {
        self.naming_only.as_ref().or(self.tasks_folder.as_ref()).map(|root| root.join(reference))
    }

    /// Every place the path of a reference may count from, whether or not a
    /// file is there: a narrow scan that misses one can't tell it is dead.
    pub fn places(&self, reference: &str) -> Vec<PathBuf> {
        self.candidates(reference).into_iter().chain(self.named_elsewhere(reference)).collect()
    }
}

/// The folder that holds the tasks folder, as an absolute path.
fn folder_of_tasks(tasks_dir: &Path) -> Option<PathBuf> {
    let given = std::path::absolute(tasks_dir).ok()?;
    let resolved = |path: &Path| without_dots_on_disk(path).unwrap_or_else(|| without_dots(path));
    // `.tasks` may be a symlink itself: the folder that holds the link counts.
    match given.file_name() {
        Some(_) => Some(resolved(given.parent()?)),
        None => Some(resolved(&given).parent()?.to_path_buf()),
    }
}

fn working_repo() -> Option<PathBuf> {
    crate::utils::git::find_repo_root(&std::env::current_dir().ok()?)
}

/// Whether the folder `inner` is below `outer`, not the same one.
fn is_inside(inner: &Path, outer: &Path) -> bool {
    crate::utils::git::repo_relative_path(outer, inner).is_some_and(|relative| !relative.as_os_str().is_empty())
}

/// The relative path that leads from the folder `base` to `file`, both
/// absolute. `None` when they share no root.
fn path_from(base: &Path, file: &Path) -> Option<PathBuf> {
    let shared = base.ancestors().find(|folder| file.starts_with(folder))?;
    let up = base.strip_prefix(shared).ok()?.components().map(|_| Component::ParentDir);
    Some(up.chain(file.strip_prefix(shared).ok()?.components()).collect())
}

/// [`without_dots`] when that names the same file, else the real path: behind
/// a symlink, `..` is the parent of the folder the link names. `None` when
/// `path` is not there.
fn without_dots_on_disk(path: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(path).ok()?;
    let by_name = without_dots(path);
    Some(if std::fs::canonicalize(&by_name).is_ok_and(|same| same == real) { by_name } else { real })
}

/// `path` with its `.` and `..` parts resolved by name, not on disk.
pub fn without_dots(path: &Path) -> PathBuf {
    let mut resolved = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            part => resolved.push(part),
        }
    }
    resolved
}
