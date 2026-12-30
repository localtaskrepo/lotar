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

/// The path of a scanned file in code references, findings and titles
/// (DEV-2392). A relative `path` counts from the working folder and is written
/// relative to the repository that folder is in, else to the one the code of
/// `tasks_dir` is in. In neither, it stays as given.
pub fn scanned_file_display(path: &Path, tasks_dir: &Path) -> String {
    from_working_repo(path, tasks_dir).map_or_else(|| repo_relative_display(path), |relative| relative.display().to_string())
}

fn from_working_repo(path: &Path, tasks_dir: &Path) -> Option<PathBuf> {
    if path.is_absolute() {
        return None;
    }
    let cwd = std::env::current_dir().ok()?;
    let given = cwd.join(path);
    let real = std::fs::canonicalize(&given).ok()?;
    // Behind a symlink, `..` is the parent of the folder the link names.
    let file = Some(without_dots(&given)).filter(|file| std::fs::canonicalize(file).is_ok_and(|same| same == real)).unwrap_or(real);
    [crate::utils::git::find_repo_root(&cwd), crate::workspace::code_repo_root(tasks_dir)]
        .into_iter()
        .flatten()
        .find_map(|root| crate::utils::git::repo_relative_path(&root, &file))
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
