//! Where the members list in use comes from, and where a new name joins it
//! (DEV-2293): the repository file that holds the list. A list from outside
//! the repository's files is never copied into a config, or later changes to
//! it would no longer apply.

use crate::config::persistence::{load_global_config, load_home_config, load_project_config_from_dir};
use crate::config::types::{ConfigError, ProjectConfig, ResolvedConfig};
use crate::types::eq_letters;
use crate::utils::paths::{global_config_path, project_config_path};
use std::path::Path;

/// The layer whose `members` a project uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MembersSource {
    /// No layer has a list.
    Nowhere,
    /// The project's own config.
    Project,
    /// The repository's `.tasks/config.yml`.
    Global,
    /// `--config`, the environment, `~/.lotar`, an instance's config, or a
    /// `.tasks/config.yml` that links to a file elsewhere, by name.
    Outside(String),
}

/// The highest layer with a members list, in the order the layers merge
/// (`resolution`): only a project's own list may be empty.
pub fn members_source(tasks_dir: &Path, project: Option<&str>) -> MembersSource {
    let outside = |name: &str| MembersSource::Outside(name.to_string());
    if crate::config::resolution::active_cli_layer().is_some_and(|(config, _)| !config.members.is_empty()) {
        return outside("--config");
    }
    if !crate::config::env_overrides::capture_env_override_snapshot_in(tasks_dir).global.members.is_empty() {
        return outside("LOTAR_MEMBERS");
    }
    let in_project = |prefix| load_project_config_from_dir(prefix, tasks_dir).is_ok_and(|config| config.members.is_some());
    if project.is_some_and(in_project) {
        return MembersSource::Project;
    }
    let in_home = || load_home_config().is_ok_and(|config| !config.members.is_empty());
    let home_lowest = crate::config::instance::home_lowest(tasks_dir);
    if !home_lowest && in_home() {
        return outside("~/.lotar");
    }
    if load_global_config(Some(tasks_dir)).is_ok_and(|config| !config.members.is_empty()) {
        let path = global_config_path(tasks_dir);
        let linked = std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_symlink());
        return if linked { outside(&path.display().to_string()) } else { MembersSource::Global };
    }
    if let Some(Ok(config)) = crate::config::instance::layer_config(tasks_dir)
        && !config.members.is_empty()
    {
        let folder = crate::config::instance::layer_root(tasks_dir).unwrap_or_default();
        return outside(&global_config_path(&folder).display().to_string());
    }
    if home_lowest && in_home() {
        return outside("~/.lotar");
    }
    MembersSource::Nowhere
}

/// Whether a ticket's new assignee or reporter joins the members list: the
/// setting is on, and the list is one lotar writes to.
pub fn new_names_join(config: &ResolvedConfig, tasks_dir: &Path, project: Option<&str>) -> bool {
    config.auto_populate_members && !matches!(members_source(tasks_dir, project), MembersSource::Outside(_))
}

/// The end of a refusal of a name the list doesn't have: where to add it, for
/// a list from outside the repository's files; empty for any other.
pub fn outside_list_note(tasks_dir: &Path, project: Option<&str>) -> String {
    match members_source(tasks_dir, project) {
        MembersSource::Outside(name) => format!(" The list comes from {name}; add the name there."),
        _ => String::new(),
    }
}

/// The config a new name changes.
pub enum MembersWrite {
    /// The list has every name already.
    Nothing,
    /// The project's config, with its own list or its first one.
    Project(Box<ProjectConfig>),
    /// The YAML of the repository's `.tasks/config.yml`.
    Global(String),
}

/// The members list with `new_names`, and the config write that adds them,
/// for the caller to stage with the ticket (DEV-55). `None` when `source` is
/// outside the repository's files: its list stays as it is.
pub fn plan_new_members(
    tasks_dir: &Path,
    project_prefix: &str,
    source: &MembersSource,
    new_names: &[String],
) -> Result<Option<(Vec<String>, MembersWrite)>, ConfigError> {
    match source {
        MembersSource::Outside(_) => Ok(None),
        MembersSource::Global => {
            let mut config = load_global_config(Some(tasks_dir))?;
            if !add_names(&mut config.members, new_names) {
                return Ok(Some((config.members, MembersWrite::Nothing)));
            }
            let yaml = crate::config::operations::preserving_global_yaml(tasks_dir, &config);
            Ok(Some((config.members, MembersWrite::Global(yaml))))
        }
        MembersSource::Project | MembersSource::Nowhere => {
            let mut config = load_project_config_from_dir(project_prefix, tasks_dir)?;
            // The first config of an existing project gives it no name: named after
            // its prefix, it would no longer be found by its full name (DEV-1694).
            if tasks_dir.join(project_prefix).is_dir() && !project_config_path(tasks_dir, project_prefix).exists() {
                config.project_name.clear();
            }
            let mut members = config.members.take().unwrap_or_default();
            if !add_names(&mut members, new_names) {
                return Ok(Some((members, MembersWrite::Nothing)));
            }
            config.members = Some(members.clone());
            Ok(Some((members, MembersWrite::Project(Box::new(config)))))
        }
    }
}

/// Whether `members` changed. A sorted list stays sorted; in any other, the
/// new names go last, so the owner's order and comments stay.
fn add_names(members: &mut Vec<String>, new_names: &[String]) -> bool {
    let before = members.len();
    let sorted = members.is_sorted_by_key(|name| name.to_ascii_lowercase());
    for name in new_names.iter().map(|name| name.trim()).filter(|name| !name.is_empty()) {
        if !members.iter().any(|existing| eq_letters(existing, name)) {
            members.push(name.to_string());
        }
    }
    let changed = members.len() > before;
    if changed && sorted {
        members.sort_by_key(|name| name.to_ascii_lowercase());
    }
    changed
}
