use crate::config::manager::ConfigManager;
use crate::config::types::ResolvedConfig;
use crate::errors::LoTaRResult;
use crate::storage::identity::{NumberScope, is_bare_number};
use crate::utils::project::{find_project, project_folder, resolve_project_input};
use crate::workspace::TasksDirectoryResolver;

/// Project detection and resolution logic
pub struct ProjectResolver {
    config_manager: ConfigManager,
    tasks_dir: std::path::PathBuf,
}

impl ProjectResolver {
    pub fn new(resolver: &TasksDirectoryResolver) -> LoTaRResult<Self> {
        let config_manager = ConfigManager::new_manager_with_tasks_dir_readonly(&resolver.path).map_err(|e| format!("Failed to load config: {}", e))?;

        Ok(Self { config_manager, tasks_dir: resolver.path.clone() })
    }

    /// Resolve project from task ID, explicit project arg, or default
    pub fn resolve_project(&mut self, task_id: &str, explicit_project: Option<&str>) -> LoTaRResult<String> {
        // Extract project from task ID if present
        let id_project = self.extract_project_from_task_id(task_id).map(|prefix| project_folder(&prefix, &self.tasks_dir).unwrap_or(prefix));

        match (explicit_project, id_project) {
            // Both explicit project and task ID prefix provided
            (Some(explicit), Some(ref id_prefix)) => {
                self.check_project_name(explicit)?;

                // Check if explicit project matches the task ID prefix
                // The explicit project could be either the prefix itself or the full project name
                // that resolves to the same prefix
                if explicit == id_prefix {
                    // Direct match - explicit project is the prefix
                    Ok(explicit.to_string())
                } else {
                    // Check if explicit project resolves to the same prefix as in task ID
                    // This allows using full project names that map to the prefix
                    let explicit_as_prefix = self.resolve_project_name_to_prefix(explicit);
                    if explicit_as_prefix == *id_prefix {
                        Ok(id_prefix.clone()) // Use the prefix from task ID
                    } else {
                        Err(format!("Project mismatch: task ID '{}' belongs to project '{}', but '{}' was specified", task_id, id_prefix, explicit).into())
                    }
                }
            }
            // Only explicit project provided
            (Some(explicit), None) => {
                self.check_project_name(explicit)?;
                // Resolve project name to its prefix
                let resolved_prefix = self.resolve_project_name_to_prefix(explicit);
                Ok(resolved_prefix)
            }
            // Only task ID prefix provided
            (None, Some(id_prefix)) => Ok(id_prefix),
            // `<repo>:<ID>` is refused later and must not save a detected default.
            (None, None) if crate::services::external_tasks::parse(task_id).is_some() => Ok(self.preview_default_project()),
            // Neither provided - use default
            (None, None) => {
                // Ensure default_project is set, auto-detecting if necessary
                let default_project =
                    self.config_manager.ensure_default_project(&self.tasks_dir).map_err(|e| format!("Failed to determine default project: {}", e))?;
                Ok(default_project)
            }
        }
    }

    /// The project a command without `--project` would use, without saving
    /// a detected default to the configuration (for dry runs).
    pub fn preview_default_project(&self) -> String {
        self.config_manager.default_project_or_detected(&self.tasks_dir)
    }

    /// Resolve a project name (which could be a full name) to its prefix
    pub fn resolve_project_name_to_prefix(&self, project_name: &str) -> String {
        // Use the existing utility function that handles project name -> prefix mapping
        resolve_project_input(project_name, self.tasks_dir.as_path())
    }

    /// An existing project is named by its prefix or configured name, whatever
    /// characters that has; only a new name is checked (DEV-1831).
    fn check_project_name(&self, project_name: &str) -> LoTaRResult<()> {
        if project_name.trim().is_empty() {
            return Err("Project name cannot be empty".into());
        }

        if find_project(project_name, &self.tasks_dir).is_some() {
            return Ok(());
        }

        // Letters and digits of any script, as in a prefix, plus underscores,
        // hyphens, and spaces, but not special characters like ! ? @ etc.
        if !project_name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == ' ') {
            return Err(
                format!("Invalid project name '{}'. Project names can only contain letters, numbers, underscores, hyphens, and spaces", project_name).into()
            );
        }

        // Should not start or end with special characters
        if project_name.starts_with('-') || project_name.starts_with('_') || project_name.ends_with('-') || project_name.ends_with('_') {
            return Err(format!("Invalid project name '{}'. Project names cannot start or end with hyphens or underscores", project_name).into());
        }

        Ok(())
    }

    /// Extract the project prefix from a task ID via the canonical parse:
    /// everything before the FINAL numeric suffix (e.g., "AUTH-123" -> "AUTH",
    /// "ABC-OPS-12" -> "ABC-OPS"). Reuses the shared project-prefix grammar
    /// (Unicode alphanumerics, digits, `_`/`-`, exact case) instead of an
    /// uppercase-ASCII-only rule, so supported prefixes keep working.
    pub fn extract_project_from_task_id(&self, task_id: &str) -> Option<String> {
        crate::storage::TaskId::parse(task_id).ok().map(|parsed| parsed.project)
    }

    /// Get the resolved global configuration
    pub fn get_config(&self) -> &ResolvedConfig {
        self.config_manager.get_resolved_config()
    }

    /// Get project-specific configuration
    pub fn get_project_config(&self, project_name: &str) -> LoTaRResult<ResolvedConfig> {
        self.config_manager.get_project_config(project_name).map_err(|e| format!("Failed to get project config for '{}': {}", project_name, e).into())
    }

    /// Validate if a task ID format is valid
    pub fn validate_task_id_format(&self, task_id: &str) -> LoTaRResult<()> {
        if task_id.is_empty() {
            return Err("Task ID cannot be empty".into());
        }

        // Check if it has a project prefix
        if self.extract_project_from_task_id(task_id).is_some() {
            // Full task ID with prefix (e.g., "AUTH-123")
            Ok(())
        } else {
            // Could be a numeric ID that uses default project (e.g., "123")
            if is_bare_number(task_id) {
                Ok(())
            } else {
                Err(format!("Invalid task ID format: '{}'. Expected format: PROJECT-NUMBER (e.g., AUTH-123) or NUMBER (e.g., 123)", task_id).into())
            }
        }
    }

    /// The full ID `task_id` names today. A bare number is a ticket of
    /// `explicit_project` when given, else of the default project, else the
    /// only ticket with that number (DEV-1668).
    pub fn get_full_task_id(&mut self, task_id: &str, explicit_project: Option<&str>) -> LoTaRResult<String> {
        match explicit_project {
            Some(_) if is_bare_number(task_id) => {
                let project = self.resolve_project(task_id, explicit_project)?;
                self.full_task_id_in(task_id, NumberScope::Only(&project))
            }
            _ => self.full_task_id_in(task_id, NumberScope::Prefer(&self.preview_default_project())),
        }
    }

    /// Replace the bare numbers in `ids` with the full IDs they name.
    pub fn resolve_numbers(&mut self, ids: &mut [String], explicit_project: Option<&str>) -> LoTaRResult<()> {
        for id in ids.iter_mut().filter(|id| is_bare_number(id.trim())) {
            *id = self.get_full_task_id(id.trim(), explicit_project)?;
        }
        Ok(())
    }

    /// [`Self::get_full_task_id`] with the project a bare number is looked up in.
    pub fn full_task_id_in(&self, task_id: &str, scope: NumberScope) -> LoTaRResult<String> {
        if is_bare_number(task_id) {
            return crate::storage::identity::resolve_number(&self.tasks_dir, task_id, scope);
        }
        if self.extract_project_from_task_id(task_id).is_some() {
            return Ok(self.follow_moves(task_id));
        }
        Err(format!("Cannot determine full task ID for: '{}'", task_id).into())
    }
}

impl ProjectResolver {
    /// An ID in any letter case names its ticket, and an old ID of a moved
    /// one the ticket it became (DEV-183). Unknown IDs, and those whose move chain is broken, stay as typed so the
    /// command's own lookup reports them.
    fn follow_moves(&self, task_id: &str) -> String {
        match crate::storage::moves::follow(&self.tasks_dir, task_id) {
            Ok(Some(current)) => current,
            _ => task_id.to_string(),
        }
    }
}

/// Public test support for constructing a ProjectResolver in integration tests
#[doc(hidden)]
pub mod test_support {
    use super::*;
    use crate::config::types::ResolvedConfig;

    /// Create a ProjectResolver from a provided ResolvedConfig and tasks_dir
    pub fn resolver_from_config(config: ResolvedConfig, tasks_dir: std::path::PathBuf) -> ProjectResolver {
        // Build a ConfigManager via public test support
        let config_manager = crate::config::manager::test_support::from_resolved_config(config);
        ProjectResolver { config_manager, tasks_dir }
    }
}
