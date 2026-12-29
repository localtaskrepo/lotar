use super::ConfigHandler;
use crate::config::candidate::ConfigScope;
use crate::config::lock::with_config_lock;
use crate::config::normalization::{
    GlobalYamlOptions, parse_global_from_yaml_str, parse_project_from_yaml_str, to_canonical_global_yaml_with, to_canonical_project_yaml,
};
use crate::config::operations::{overwrite_global_config, overwrite_project_config};
use crate::config::types::{GlobalConfig, ProjectConfig};
use crate::config::unknown_keys::{UnknownKey, unknown_keys};
use crate::errors::{LoTaRError, LoTaRResult};
use crate::output::{OutputFormat, OutputRenderer};
use crate::utils::yaml::comments;
use crate::workspace::TasksDirectoryResolver;
use std::path::{Path, PathBuf};

impl ConfigHandler {
    pub(super) fn handle_config_normalize(
        resolver: &TasksDirectoryResolver,
        renderer: &OutputRenderer,
        global: bool,
        project: Option<String>,
        write: bool,
    ) -> LoTaRResult<()> {
        use crate::storage::safety::validate_project_prefix;
        use crate::utils::paths;

        let tasks_dir = &resolver.path;
        let mut files: Vec<ConfigFile> = Vec::new();

        // Parse every file before the first write, so an invalid one changes nothing.
        let global_path = paths::global_config_path(tasks_dir);
        if (global || project.is_none()) && global_path.exists() {
            files.push(ConfigFile::load(tasks_dir, &ConfigScope::Global)?);
        }

        let mut prefixes: Vec<String> = Vec::new();
        if let Some(prefix) = project {
            validate_project_prefix(&prefix)?;
            let path = paths::project_config_path(tasks_dir, &prefix);
            if !path.exists() {
                return Err(format!("Project config not found: {}", path.display()).into());
            }
            prefixes.push(prefix);
        } else if !global {
            // If neither --global nor --project specified, normalize all project configs
            for (prefix, dir) in crate::utils::filesystem::list_visible_subdirs(tasks_dir) {
                if !dir.join("config.yml").exists() {
                    continue;
                }
                match validate_project_prefix(&prefix) {
                    Ok(()) => prefixes.push(prefix),
                    Err(reason) => renderer.emit_warning(format_args!("Skipping {}: {}", dir.display(), reason)),
                }
            }
        }
        for prefix in prefixes {
            files.push(ConfigFile::load(tasks_dir, &ConfigScope::Project(prefix))?);
        }

        if !write && matches!(renderer.format, OutputFormat::Json) {
            let files: Vec<serde_json::Value> = files.iter().map(ConfigFile::preview).collect();
            renderer.emit_json(&serde_json::json!({ "status": "success", "files": files }));
            return Ok(());
        }

        if files.is_empty() {
            renderer.emit_info("No configuration files found to normalize");
            return Ok(());
        }

        let mut changed = 0usize;
        for mut file in files {
            if write && file.current != file.canonical {
                file = with_config_lock(tasks_dir, &file.scope(), || {
                    // What another command wrote since the read above stays.
                    let file = ConfigFile::load(tasks_dir, &file.scope())?;
                    if file.current != file.canonical {
                        file.write(tasks_dir)?;
                    }
                    Ok::<_, LoTaRError>(file)
                })?;
            }
            let unchanged = file.current == file.canonical;
            if unchanged {
                renderer.emit_info(format_args!("Unchanged {} -> {}", file.label, file.path.display()));
            } else if !write {
                renderer.emit_info(format_args!("Would normalize {} -> {}", file.label, file.path.display()));
            }

            for key in file.unknown.iter().filter(|_| !write) {
                renderer.emit_warning(format_args!("Would drop '{}' from {}: {}", key.path, file.label, key.reason));
            }

            if !write && file.drops_comments() {
                renderer.emit_warning(format_args!("Would drop the comments from {}", file.label));
            }

            if !write {
                renderer.emit_raw_stdout(&file.canonical);
            } else if !unchanged {
                renderer.emit_success(format_args!("Normalized {} -> {}", file.label, file.path.display()));
                for key in &file.unknown {
                    renderer.emit_warning(format_args!("Dropped '{}' from {}: {}", key.path, file.label, key.reason));
                }
                if file.drops_comments() {
                    renderer.emit_warning(format_args!("Dropped the comments from {}", file.label));
                }
                changed += 1;
            }
        }

        if write {
            renderer.emit_success(format_args!("Normalization complete ({} file(s) updated)", changed));
        }
        Ok(())
    }
}

/// A config file to normalize: what it holds now and its canonical form.
struct ConfigFile {
    label: String,
    path: PathBuf,
    current: String,
    canonical: String,
    /// The keys the canonical form leaves out because lotar doesn't read them.
    unknown: Vec<UnknownKey>,
    parsed: Parsed,
}

impl ConfigFile {
    fn load(tasks_dir: &Path, scope: &ConfigScope) -> LoTaRResult<Self> {
        match scope {
            ConfigScope::Global => {
                let path = crate::utils::paths::global_config_path(tasks_dir);
                let current = read(&path)?;
                let parsed = parse_global_from_yaml_str(&current).map_err(|err| err.in_file(&path))?;
                let unknown = unknown_keys(&current, true);
                // The same rule as the write: a port the file sets stays, also the default one.
                let options = GlobalYamlOptions { explicit_server_port: crate::config::persistence::global_config_sets_server_port(tasks_dir) };
                let canonical = to_canonical_global_yaml_with(&parsed, options);
                Ok(Self { label: "global".to_string(), path, current, canonical, unknown, parsed: Parsed::Global(Box::new(parsed)) })
            }
            ConfigScope::Project(prefix) => {
                let path = crate::utils::paths::project_config_path(tasks_dir, prefix);
                let current = read(&path)?;
                let parsed = parse_project_from_yaml_str(prefix, &current).map_err(|err| err.in_file(&path))?;
                let canonical = to_canonical_project_yaml(&parsed);
                let unknown = unknown_keys(&current, false);
                let parsed = Parsed::Project(prefix.clone(), Box::new(parsed));
                Ok(Self { label: format!("project:{prefix}"), path, current, canonical, unknown, parsed })
            }
        }
    }

    fn scope(&self) -> ConfigScope {
        match &self.parsed {
            Parsed::Global(_) => ConfigScope::Global,
            Parsed::Project(prefix, _) => ConfigScope::Project(prefix.clone()),
        }
    }

    /// Replace the file with its canonical form.
    fn write(&self, tasks_dir: &Path) -> LoTaRResult<()> {
        match &self.parsed {
            Parsed::Global(config) => overwrite_global_config(tasks_dir, config)?,
            Parsed::Project(prefix, config) => overwrite_project_config(tasks_dir, prefix, config)?,
        }
        Ok(())
    }

    /// Whether the file has a comment that its canonical form doesn't.
    fn drops_comments(&self) -> bool {
        comments(&self.current).any(|comment| !self.canonical.lines().any(|line| line == comment))
    }

    /// Its entry in the JSON object of a run without `--write`.
    fn preview(&self) -> serde_json::Value {
        let (scope, prefix) = match &self.parsed {
            Parsed::Global(_) => ("global", None),
            Parsed::Project(prefix, _) => ("project", Some(prefix)),
        };
        serde_json::json!({
            "scope": scope,
            "prefix": prefix,
            "path": self.path.display().to_string(),
            "would_change": self.current != self.canonical,
            "unknown_keys": self.unknown.iter().map(|key| &key.path).collect::<Vec<_>>(),
            "drops_comments": self.drops_comments(),
            "yaml": self.canonical,
        })
    }
}

enum Parsed {
    Global(Box<GlobalConfig>),
    /// The project's prefix and its config.
    Project(String, Box<ProjectConfig>),
}

fn read(path: &Path) -> LoTaRResult<String> {
    std::fs::read_to_string(path).map_err(|e| format!("Failed to read {}: {}", path.display(), e).into())
}
