use crate::config::types::GlobalConfig;
use crate::utils::project::generate_unique_project_prefix;
use std::path::Path;

/// Ensure the global configuration exists for the provided tasks root.
///
/// When no configuration is present we create one with a best-effort
/// default project prefix: the explicit `project_context`, else an existing
/// project. A folder without a project gets no default: a name guessed from
/// the repository would name a project it doesn't have, and once another one
/// is created every add without a project would be refused (DEV-2513).
pub fn ensure_global_config(root_path: &Path, project_context: Option<&str>) -> std::io::Result<()> {
    let global_config_path = crate::utils::paths::global_config_path(root_path);

    if global_config_path.exists() {
        return Ok(());
    }

    let mut global_config = GlobalConfig::default();

    if let Some(prefix) = determine_smart_default_project(root_path, project_context) {
        global_config.default_project = prefix;
    }

    let config_yaml = crate::config::normalization::to_canonical_global_yaml(&global_config);
    crate::config::lock::create_global_config(root_path, &config_yaml)
}

fn determine_smart_default_project(root_path: &Path, project_context: Option<&str>) -> Option<String> {
    if let Some(project_name) = project_context
        && let Ok(prefix) = generate_unique_project_prefix(project_name, root_path)
    {
        return Some(prefix);
    }

    if let Some(existing) = crate::config::persistence::auto_detect_prefix(root_path) {
        return Some(existing);
    }

    crate::utils::store_folders::project_dirs(root_path).into_iter().map(|(dir_name, _)| dir_name).next()
}
