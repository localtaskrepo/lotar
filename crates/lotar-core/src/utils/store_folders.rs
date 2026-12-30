//! The top-level folders of a tasks directory that `attachments.dir` or
//! `sync.reports_dir` uses. Such a folder is no project while it holds neither
//! a `config.yml` nor a ticket (DEV-2356).

use crate::config::types::{GlobalConfig, ProjectConfig};
use std::path::{Component, Path, PathBuf};

/// One setting that puts files in a folder of the tasks directory.
struct StoreFolder {
    /// The top-level folder as the setting spells it.
    name: String,
    /// The store is an `@` folder inside, where a project keeps its own (`DEV/@attachments`).
    inside_project: bool,
    /// The setting and where it is set, for messages.
    setting: String,
}

/// The projects in `tasks_dir` with their folders, sorted by name: its
/// visible folders without the ones only a store uses.
pub fn project_dirs(tasks_dir: &Path) -> Vec<(String, PathBuf)> {
    let mut dirs = crate::utils::filesystem::list_visible_subdirs(tasks_dir);
    let stores = stores_without_project(tasks_dir, &dirs);
    dirs.retain(|(name, _)| !stores.contains(name));
    dirs
}

/// The folders [`project_dirs`] leaves out.
pub fn non_project_folders(tasks_dir: &Path) -> Vec<String> {
    stores_without_project(tasks_dir, &crate::utils::filesystem::list_visible_subdirs(tasks_dir))
}

/// Refuses to start a project in the folder `prefix` when a setting uses it
/// for its files. A folder that is a project already, and one whose store is
/// in an `@` folder inside it, can take tickets.
pub fn check_not_store_folder(prefix: &str, tasks_dir: &Path) -> Result<(), String> {
    match store_folder(prefix, tasks_dir) {
        Some(store) => Err(format!(
            "'{}' can't be a project: {} uses this folder of the tasks directory for its files. Choose another project, or change the setting.",
            store.name, store.setting
        )),
        None => Ok(()),
    }
}

/// The name of the folder [`check_not_store_folder`] refuses for `input`, typed in any letter case.
pub(crate) fn refused_folder(input: &str, tasks_dir: &Path) -> Option<String> {
    store_folder(input, tasks_dir).map(|store| store.name)
}

fn store_folder(prefix: &str, tasks_dir: &Path) -> Option<StoreFolder> {
    if !crate::storage::safety::is_valid_project_prefix(prefix) || holds_config(&tasks_dir.join(prefix)) {
        return None;
    }
    let store = stores(tasks_dir).into_iter().find(|store| !store.inside_project && same_name(&store.name, prefix))?;
    let is_project = project_dirs(tasks_dir).iter().any(|(name, _)| same_name(name, prefix));
    (!is_project).then_some(store)
}

/// Reads the settings only when a folder has no config, and looks for tickets
/// only in a folder that a setting uses: every project lookup comes through here.
fn stores_without_project(tasks_dir: &Path, dirs: &[(String, PathBuf)]) -> Vec<String> {
    let mut candidates = dirs.iter().filter(|(_, path)| !holds_config(path)).peekable();
    if candidates.peek().is_none() {
        return Vec::new();
    }
    let stores = stores(tasks_dir);
    candidates
        .filter(|(name, path)| stores.iter().any(|store| same_name(&store.name, name)) && crate::storage::layout::max_number(path) == 0)
        .map(|(name, _)| name.clone())
        .collect()
}

fn holds_config(folder: &Path) -> bool {
    folder.join("config.yml").exists()
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// What the two settings use, in every layer that sets them: a value that
/// another layer overrides here may be the one that counts for a teammate.
/// Reads the layers themselves, since resolving the config looks up projects.
/// A config that can't be read is skipped; its own loader reports it.
fn stores(tasks_dir: &Path) -> Vec<StoreFolder> {
    let mut found = Vec::new();
    let mut add = |setting: &str, place: &str, value: &str| {
        for (name, inside_project) in top_folders(tasks_dir, value) {
            found.push(StoreFolder { name, inside_project, setting: format!("{setting} ({place})") });
        }
    };
    let mut add_global = |place: &str, config: &GlobalConfig| {
        add("attachments.dir", place, &config.attachments_dir);
        add("sync.reports_dir", place, &config.sync_reports_dir);
    };
    if let Some((config, _)) = crate::config::resolution::active_cli_layer() {
        add_global("--config", &config);
    }
    if let Ok(config) = crate::config::persistence::load_global_config(Some(tasks_dir)) {
        add_global("global config", &config);
    }
    if let Ok(config) = crate::config::persistence::load_home_config() {
        add_global("home config", &config);
    }
    for (setting, field) in [("attachments.dir", "attachments_dir"), ("sync.reports_dir", "sync_reports_dir")] {
        if let Some((variable, value)) = crate::config::env_overrides::env_text(field) {
            add(setting, &format!("environment variable {variable}"), &value);
        }
    }
    for (prefix, path) in crate::utils::filesystem::list_visible_subdirs(tasks_dir) {
        if !holds_config(&path) {
            continue;
        }
        let Ok(ProjectConfig { attachments_dir, sync_reports_dir, .. }) = crate::config::persistence::load_project_config_from_dir(&prefix, tasks_dir) else {
            continue;
        };
        let place = format!("config of project {prefix}");
        for (setting, value) in [("attachments.dir", attachments_dir), ("sync.reports_dir", sync_reports_dir)] {
            if let Some(value) = value {
                add(setting, &place, &value);
            }
        }
    }
    found
}

/// The top-level folders of `tasks_dir` that the setting value `raw` is or
/// lies in, each with whether the rest of the path starts with an `@` folder.
/// An absolute path may lead there by its own spelling, by a link, or both.
fn top_folders(tasks_dir: &Path, raw: &str) -> Vec<(String, bool)> {
    let raw = raw.trim();
    let value = Path::new(raw);
    if raw.is_empty() || crate::utils::paths::dir_setting_problem(raw).is_some() {
        return Vec::new();
    }
    if !value.is_absolute() {
        return first_folder(value).into_iter().collect();
    }
    let spelled = value.strip_prefix(tasks_dir).ok().and_then(first_folder);
    let real = real_path(tasks_dir).zip(real_path(value)).and_then(|(root, path)| first_folder(path.strip_prefix(root).ok()?));
    let mut folders: Vec<(String, bool)> = spelled.into_iter().chain(real).collect();
    folders.dedup();
    folders
}

fn first_folder(relative: &Path) -> Option<(String, bool)> {
    let mut parts = relative.components().filter(|part| *part != Component::CurDir);
    let Component::Normal(name) = parts.next()? else { return None };
    let inside_project = matches!(parts.next(), Some(Component::Normal(next)) if next.to_string_lossy().starts_with('@'));
    Some((name.to_str()?.to_string(), inside_project))
}

/// `path` with its links resolved, as far as it exists.
fn real_path(path: &Path) -> Option<PathBuf> {
    path.ancestors().find_map(|existing| Some(existing.canonicalize().ok()?.join(path.strip_prefix(existing).ok()?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_names_the_top_level_folder_it_lies_in() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join(".tasks");
        std::fs::create_dir_all(&root).unwrap();
        let absolute = |rest: &str| root.join(rest).display().to_string();
        for (raw, expected) in [
            ("uploads", Some(("uploads", false))),
            (" ./uploads/2026 ", Some(("uploads", false))),
            ("DEV/@attachments", Some(("DEV", true))),
            ("@attachments", Some(("@attachments", false))),
            (&absolute("uploads/new"), Some(("uploads", false))),
            (&absolute(""), None),
            (&tmp.path().join("uploads").display().to_string(), None),
            (".", None),
            ("", None),
            ("../uploads", None),
        ] {
            let expected: Vec<(String, bool)> = expected.map(|(name, inside)| (name.to_string(), inside)).into_iter().collect();
            assert_eq!(top_folders(&root, raw), expected, "{raw}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_absolute_path_through_a_link_counts() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join(".tasks");
        std::fs::create_dir_all(root.join("uploads")).unwrap();
        std::os::unix::fs::symlink(root.join("uploads"), tmp.path().join("link")).unwrap();
        assert_eq!(top_folders(&root, &tmp.path().join("link").display().to_string()), [("uploads".to_string(), false)]);
    }
}
