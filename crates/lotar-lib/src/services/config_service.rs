use crate::api_types::ProjectDTO;
use crate::config::AgentConfigExt;
use crate::config::candidate::ConfigScope;
use crate::config::manager::ConfigManager;
use crate::config::source_labels::{
    Layers, build_global_source_labels_with_port, build_project_source_labels_with_port, collapse_label_to_scope, config_source_entries,
};
use crate::config::types::{ConfigError, CustomFieldsFrom};
use crate::config::validation::errors::ValidationResult;
use crate::errors::{LoTaRError, LoTaRResult};
use crate::workspace::TasksDirectoryResolver;
use jiff::Timestamp;
use std::collections::BTreeMap;

#[derive(Debug)]
pub struct ConfigSetOutcome {
    pub updated: bool,
    pub validation: ValidationResult,
    /// The version of the config file after this write.
    pub version: String,
}

pub struct ConfigService;

impl ConfigService {
    /// The prefix of the project whose config a REST or MCP call reads. A
    /// name without a project is an error (DEV-1825), except the default
    /// project's: the web UI reads its config before its first ticket.
    pub fn read_scope(tasks_dir: &std::path::Path, project: Option<&str>) -> Result<Option<String>, String> {
        let Some(name) = project.map(str::trim).filter(|name| !name.is_empty()) else {
            return Ok(None);
        };
        crate::utils::project::existing_project(name, tasks_dir).map(Some).or_else(|unknown| {
            let config = ConfigManager::new_manager_with_tasks_dir_readonly(tasks_dir).map_err(|e| format!("Failed to load config: {e}"))?;
            let default_project = &config.get_resolved_config().default_project;
            if default_project.eq_ignore_ascii_case(name) { Ok(Some(default_project.clone())) } else { Err(unknown) }
        })
    }

    pub fn show(resolver: &TasksDirectoryResolver, project_prefix: Option<&str>) -> LoTaRResult<serde_json::Value> {
        let mgr = ConfigManager::new_manager_with_tasks_dir_readonly(&resolver.path)
            .map_err(|e| LoTaRError::ValidationError(format!("Failed to load config: {}", e)))?;

        if let Some(prefix) = project_prefix {
            let project_cfg =
                mgr.get_project_config(prefix).map_err(|e| LoTaRError::ValidationError(format!("Failed to load project config for '{}': {}", prefix, e)))?;
            let mut value = serde_json::to_value(project_cfg).map_err(|e| LoTaRError::SerializationError(e.to_string()))?;
            // Computed completion-policy fields (DEV-21) alongside the raw
            // override: the effective done set for THIS project and the
            // live server-local calendar day.
            if let Ok(resolved) = crate::config::resolution::config_for_project(resolver.path.as_path(), Some(prefix)) {
                insert_computed_completion_fields(&mut value, &resolved);
                insert_offered_custom_fields(&mut value, &resolved, resolver, Some(prefix));
            }
            redact_config(&mut value);
            Ok(value)
        } else {
            let mut value = serde_json::to_value(mgr.get_resolved_config()).map_err(|e| LoTaRError::SerializationError(e.to_string()))?;
            insert_computed_completion_fields(&mut value, mgr.get_resolved_config());
            insert_offered_custom_fields(&mut value, mgr.get_resolved_config(), resolver, None);
            redact_config(&mut value);
            Ok(value)
        }
    }

    /// Inspect effective config and field provenance
    pub fn inspect(resolver: &TasksDirectoryResolver, project_prefix: Option<&str>) -> LoTaRResult<serde_json::Value> {
        use crate::config::persistence;
        use crate::config::types::GlobalConfig;
        use crate::utils::paths;

        let mgr = ConfigManager::new_manager_with_tasks_dir_readonly(&resolver.path)
            .map_err(|e| LoTaRError::ValidationError(format!("Failed to load config: {}", e)))?;

        let resolved_global = mgr.get_resolved_config().clone();

        let global_path = paths::global_config_path(&resolver.path);
        let has_global_file = global_path.exists();
        let global_port_explicit = persistence::global_config_sets_server_port(&resolver.path);
        let global_cfg = persistence::load_global_config(Some(&resolver.path)).ok();
        let home_cfg = persistence::load_home_config().ok();
        let instance_cfg = crate::config::instance::layer_config(&resolver.path).and_then(Result::ok);
        let home_lowest = crate::config::instance::home_lowest(&resolver.path);
        let layers = Layers { global: &global_cfg, home: &home_cfg, instance: &instance_cfg, home_lowest, tasks_dir: Some(&resolver.path) };
        let global_raw: GlobalConfig = global_cfg.clone().unwrap_or_default();

        let mut project_exists = false;
        let mut project_raw_val = serde_json::json!({});
        let mut project_cfg = None;

        let (mut effective_val, sources_by_path) = if let Some(prefix) = project_prefix {
            let resolved_project =
                mgr.get_project_config(prefix).map_err(|e| LoTaRError::ValidationError(format!("Failed to load project config for '{}': {}", prefix, e)))?;
            let effective_val = serde_json::to_value(&resolved_project).map_err(|e| LoTaRError::SerializationError(e.to_string()))?;

            project_cfg = persistence::load_project_config_from_dir(prefix, &resolver.path).ok();
            if let Some(cfg) = project_cfg.as_ref() {
                project_exists = true;
                project_raw_val = serde_json::to_value(cfg).unwrap_or(serde_json::json!({}));
            }

            let sources = build_project_source_labels_with_port(&resolved_project, &resolved_global, project_cfg.as_ref(), layers, global_port_explicit);

            (effective_val, sources)
        } else {
            let effective_val = serde_json::to_value(&resolved_global).map_err(|e| LoTaRError::SerializationError(e.to_string()))?;
            let sources = build_global_source_labels_with_port(&resolved_global, layers, global_port_explicit);
            (effective_val, sources)
        };

        let mut sources = serde_json::Map::new();
        let is_project_scope = project_prefix.is_some();

        for entry in config_source_entries() {
            if is_project_scope && entry.inspect_key == "default_project" {
                let scope = if has_global_file { "global" } else { "built_in" };
                sources.insert(entry.inspect_key.to_string(), serde_json::Value::String(scope.to_string()));
                continue;
            }

            if let Some(label) = sources_by_path.get(entry.path) {
                let collapsed = collapse_label_to_scope(label);
                sources.insert(entry.inspect_key.to_string(), serde_json::Value::String(collapsed.to_string()));
            }
        }

        let mut global_effective_val = serde_json::to_value(&resolved_global).unwrap_or(serde_json::json!({}));
        let mut global_raw_val = serde_json::to_value(&global_raw).unwrap_or(serde_json::json!({}));
        // Computed completion-policy fields (DEV-21) on the effective and
        // global-effective views; raw views stay raw.
        insert_computed_completion_fields(&mut effective_val, &resolved_for_computed(project_prefix, &resolved_global, &mgr));
        insert_computed_completion_fields(&mut global_effective_val, &resolved_global);
        for value in [&mut effective_val, &mut global_effective_val, &mut global_raw_val, &mut project_raw_val] {
            redact_config(value);
        }

        let mut auth_profiles = global_raw.auth_profiles.clone();
        if let Some(home) = home_cfg.as_ref() {
            for (key, profile) in &home.auth_profiles {
                auth_profiles.insert(key.clone(), profile.clone());
            }
        }
        if let Some(cfg) = project_cfg.as_ref() {
            for (key, profile) in &cfg.auth_profiles {
                auth_profiles.insert(key.clone(), profile.clone());
            }
        }
        let mut auth_profiles_val = serde_json::to_value(&auth_profiles).unwrap_or(serde_json::json!({}));
        strip_auth_profiles(&mut auth_profiles_val);

        Ok(serde_json::json!({
            "effective": effective_val,
            "global_effective": global_effective_val,
            "global_raw": global_raw_val,
            "auth_profiles": auth_profiles_val,
            "sources": serde_json::Value::Object(sources),
            "has_global_file": has_global_file,
            "project_exists": project_exists,
            "project_raw": project_raw_val,
        }))
    }

    /// Create a new project configuration with optional overrides.
    pub fn create_project(
        resolver: &TasksDirectoryResolver,
        name: &str,
        explicit_prefix: Option<&str>,
        values: Option<&BTreeMap<String, String>>,
    ) -> LoTaRResult<ProjectDTO> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(LoTaRError::ValidationError("Project name is required".to_string()));
        }

        let tasks_dir = &resolver.path;

        // Ensure the project name does not collide with existing prefixes or names.
        for (prefix, _) in crate::utils::filesystem::list_visible_subdirs(tasks_dir) {
            if prefix.eq_ignore_ascii_case(trimmed) {
                return Err(LoTaRError::ValidationError(format!(
                    "Project name '{}' conflicts with existing prefix '{}'. Choose a different name.",
                    trimmed, prefix
                )));
            }

            if let Ok(cfg) = crate::config::persistence::load_project_config_from_dir(&prefix, tasks_dir)
                && cfg.project_name.eq_ignore_ascii_case(trimmed)
            {
                return Err(LoTaRError::ValidationError(format!("Project '{}' already exists.", cfg.project_name)));
            }
        }

        let prefix = if let Some(raw) = explicit_prefix {
            let normalized = raw.trim().to_uppercase();
            if normalized.is_empty() {
                return Err(LoTaRError::ValidationError("Project prefix cannot be empty".into()));
            }
            crate::config::operations::validate_field_value("default_project", &normalized).map_err(|e| LoTaRError::ValidationError(e.to_string()))?;
            crate::utils::project::validate_explicit_prefix(&normalized, trimmed, tasks_dir.as_path()).map_err(LoTaRError::ValidationError)?;
            normalized
        } else {
            crate::utils::project::generate_unique_project_prefix(trimmed, tasks_dir.as_path()).map_err(LoTaRError::ValidationError)?
        };

        let project_dir = crate::utils::paths::project_dir(tasks_dir, &prefix);
        if project_dir.exists() {
            return Err(LoTaRError::ValidationError(format!("Project prefix '{}' already exists.", prefix)));
        }

        let mut updates = values.cloned().unwrap_or_default();
        updates.insert("project_name".to_string(), trimmed.to_string());

        let _ = Self::set_in_scope(resolver, &updates, &ConfigScope::Project(prefix.clone()), None)?;

        Ok(ProjectDTO { name: trimmed.to_string(), prefix })
    }

    /// The folder of the project a config change is for: the one `project`
    /// names (prefix or full name), else the default project, else the first
    /// existing one; `None` when there is none to pick. Setting a field never
    /// creates a project, so a name without a folder is an error (DEV-1049,
    /// DEV-1100, DEV-1695). Reads only; the CLI, REST and MCP share it.
    pub fn existing_project(tasks_dir: &std::path::Path, project: Option<&str>) -> Result<Option<String>, String> {
        use crate::utils::project::{generate_project_prefix, resolve_project_input};

        let explicit = project.map(str::trim).filter(|name| !name.is_empty());
        let default_project = if explicit.is_none() {
            let config = ConfigManager::new_manager_with_tasks_dir_readonly(tasks_dir).map_err(|e| format!("Failed to load config: {}", e))?;
            config.get_resolved_config().default_project.clone()
        } else {
            String::new()
        };
        let (label, name) = match explicit {
            Some(name) => ("Project", name),
            None if default_project.is_empty() => return Ok(crate::config::persistence::auto_detect_prefix(tasks_dir)),
            None => ("Default project", default_project.as_str()),
        };

        let prefix = resolve_project_input(name, tasks_dir);
        if crate::utils::filesystem::list_visible_subdirs(tasks_dir).iter().any(|(folder, _)| *folder == prefix) {
            return Ok(Some(prefix));
        }
        // Its usual prefix may be another project's (DEV-1694).
        let prefix = if prefix == generate_project_prefix(name) { String::new() } else { format!(" --prefix {prefix}") };
        Err(format!("{label} '{name}' not found. Hint: create it first with 'lotar config init --project {name}{prefix}'."))
    }

    /// Set one or more fields with validation; returns aggregate result
    /// information.
    ///
    /// Builds ONE candidate through the shared DEV-71 pipeline: names are
    /// canonicalized (flat and dotted), schema/config/resolved/real-task
    /// validation runs against a precedence-faithful snapshot, and a single
    /// atomic write persists all entries together — all-or-nothing even when
    /// some entries are valid and a later one is rejected. No configuration
    /// artifacts are created before validation succeeds. REST and MCP callers
    /// have no force escape: task conflicts reject the request.
    pub fn set(
        resolver: &TasksDirectoryResolver,
        values: &std::collections::BTreeMap<String, String>,
        global: bool,
        project: Option<&str>,
    ) -> LoTaRResult<ConfigSetOutcome> {
        Self::set_expecting(resolver, values, global, project, None)
    }

    /// [`Self::set`], refused as a conflict when `expected_version` is no
    /// longer the version of the scope's config file (DEV-2271).
    pub fn set_expecting(
        resolver: &TasksDirectoryResolver,
        values: &BTreeMap<String, String>,
        global: bool,
        project: Option<&str>,
        expected_version: Option<String>,
    ) -> LoTaRResult<ConfigSetOutcome> {
        let scope = if global {
            ConfigScope::Global
        } else {
            ConfigScope::Project(Self::existing_project(&resolver.path, project).map_err(LoTaRError::ValidationError)?.ok_or_else(|| {
                LoTaRError::ValidationError("No default project set. Provide 'project' in the request or set a default project first.".to_string())
            })?)
        };
        Self::set_in_scope(resolver, values, &scope, expected_version)
    }

    /// The write behind [`Self::set_expecting`], for a scope the caller has checked:
    /// only `create_project` passes a project that doesn't exist yet.
    fn set_in_scope(
        resolver: &TasksDirectoryResolver,
        values: &BTreeMap<String, String>,
        scope: &ConfigScope,
        expected_version: Option<String>,
    ) -> LoTaRResult<ConfigSetOutcome> {
        use crate::config::candidate::{self, ConfigSetRequest};

        let tasks_dir = resolver.path.as_path();

        // Canonicalize and schema-validate the RAW values before any rewrite —
        // including the dedup-to-clear conversion below — so REST/MCP share
        // the CLI's exact invalid-value contract: a malformed CSV such as
        // "Todo,,Done" can never normalize its way into an accepted clear.
        let is_global = matches!(scope, ConfigScope::Global);
        let canonical_entries = candidate::canonicalize_entries(&values.iter().map(|(k, v)| (k.clone(), v.clone())).collect::<Vec<_>>(), is_global)
            .map_err(|e| LoTaRError::ValidationError(e.to_string()))?;
        candidate::validate_raw_entries(tasks_dir, &canonical_entries, is_global).map_err(|e| LoTaRError::ValidationError(e.to_string()))?;

        let mut entries: Vec<(String, String)> = Vec::with_capacity(canonical_entries.len());
        if let ConfigScope::Project(_) = scope {
            // When setting project fields, avoid storing duplicates of global
            // values: an empty entry clears the override instead. The dedup
            // load is deliberately tolerant (DEV-21): when the existing
            // config already carries an invalid read-time value (e.g. a
            // hand-edited explicit done policy), repair through this same
            // pipeline must stay possible, so the dedup pass is skipped and
            // the candidate pipeline performs the full validation.
            let resolved_global = ConfigManager::new_manager_with_tasks_dir_readonly(tasks_dir).ok().map(|mgr| mgr.get_resolved_config().clone());
            for (field, value) in &canonical_entries {
                if value.trim().is_empty() || resolved_global.as_ref().is_some_and(|global| Self::value_matches_global(global, field, value)) {
                    entries.push((field.clone(), String::new()));
                } else {
                    entries.push((field.clone(), value.clone()));
                }
            }
        } else {
            entries = canonical_entries;
        }

        let result = candidate::apply_config_set(tasks_dir, scope, &ConfigSetRequest { entries, force: false, dry_run: false, expected_version }).map_err(
            |e| match e {
                ConfigError::Conflict(message) => LoTaRError::Conflict(message),
                other => LoTaRError::ValidationError(other.to_string()),
            },
        )?;

        Ok(ConfigSetOutcome { updated: result.updated, validation: result.validation, version: result.version })
    }

    /// Add one agent profile to the project (or global) config through the
    /// regular `agents` field write, so validation, canonical formatting and
    /// change events match `config set`, as does the check that the project
    /// exists. Refuses a name that already resolves for that scope, including
    /// one inherited from the global config.
    pub fn add_agent_profile(
        resolver: &TasksDirectoryResolver,
        project: Option<&str>,
        global: bool,
        name: &str,
        profile: crate::config::types::AgentProfileDetail,
    ) -> LoTaRResult<ConfigSetOutcome> {
        let tasks_dir = resolver.path.as_path();
        let name = name.trim();
        let project = if global { None } else { Self::existing_project(tasks_dir, project).map_err(LoTaRError::ValidationError)? };
        if !global && project.is_none() {
            return Err(LoTaRError::ValidationError("No project given and no default project set".to_string()));
        }
        // The write replaces the whole `agents` field, so another profile added since it was read would go (DEV-2258).
        let scope = project.clone().map_or(ConfigScope::Global, ConfigScope::Project);
        crate::config::lock::with_config_lock(tasks_dir, &scope, || Self::write_agent_profile(resolver, project.as_deref(), name, profile))
    }

    /// The read and write behind [`Self::add_agent_profile`], under the config's lock.
    fn write_agent_profile(
        resolver: &TasksDirectoryResolver,
        project: Option<&str>,
        name: &str,
        profile: crate::config::types::AgentProfileDetail,
    ) -> LoTaRResult<ConfigSetOutcome> {
        let tasks_dir = resolver.path.as_path();
        let resolved = crate::config::resolution::config_for_project(tasks_dir, project).map_err(|e| LoTaRError::ValidationError(e.to_string()))?;
        if resolved.agent().agent_profiles_written.contains_key(name) {
            return Err(LoTaRError::ValidationError(format!("An agent named '{name}' already exists")));
        }
        let mut agents = match project {
            None => {
                crate::config::persistence::load_global_config(Some(tasks_dir)).map_err(|e| LoTaRError::ValidationError(e.to_string()))?.agent().agents.clone()
            }
            Some(prefix) => crate::config::persistence::load_project_config_from_dir(prefix, tasks_dir)
                .map_err(|e| LoTaRError::ValidationError(e.to_string()))?
                .agent()
                .agents
                .clone()
                .unwrap_or_default(),
        };
        let simple = profile.model.is_none() && profile.effort.is_none() && profile.permissions.is_none();
        agents.insert(
            name.to_string(),
            if simple {
                crate::config::types::AgentProfileConfig::Runner(profile.runner)
            } else {
                crate::config::types::AgentProfileConfig::Detailed(Box::new(profile))
            },
        );
        let value = serde_json::to_string(&agents).map_err(|e| LoTaRError::ValidationError(e.to_string()))?;
        let values = std::collections::BTreeMap::from([("agents".to_string(), value)]);
        Self::set(resolver, &values, project.is_none(), project)
    }

    /// Whether a project-scope value equals the resolved global value for the
    /// same canonical field (so storing it would be a redundant duplicate
    /// override). Callers must have canonicalized and schema-validated the
    /// raw entry first; this comparison must never be the acceptance path for
    /// a malformed value.
    fn value_matches_global(global: &crate::config::types::ResolvedConfig, key: &str, raw_value: &str) -> bool {
        let value = raw_value;
        let value_trim = value.trim();
        // The setter's own reading, so a list and comma text compare alike (DEV-2214).
        let entries = crate::config::operations::parse_simple_csv(value);
        let parse_bool = |raw: &str| -> Option<bool> {
            match raw.trim().to_lowercase().as_str() {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            }
        };
        let parse_alias_pairs = |raw: &str| -> Option<Vec<(String, String)>> {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Some(Vec::new());
            }
            if let Ok(map) = serde_yaml_ng::from_str::<std::collections::HashMap<String, String>>(trimmed) {
                let mut vec: Vec<(String, String)> = map.into_iter().map(|(k, v)| (k.to_lowercase(), v.trim().to_string())).collect();
                vec.sort();
                return Some(vec);
            }
            let mut vec: Vec<(String, String)> = Vec::new();
            for entry in trimmed.split([',', ';', '\n']) {
                let entry = entry.trim();
                if entry.is_empty() {
                    continue;
                }
                let (alias, target) = entry.split_once('=').or_else(|| entry.split_once(':'))?;
                vec.push((alias.trim().to_lowercase(), target.trim().to_string()));
            }
            vec.sort();
            Some(vec)
        };

        match key {
            // `[]` is an explicit "none", never a copy of an empty global list.
            "tags" | "custom_fields" if entries.is_empty() && value_trim.starts_with('[') => false,
            // An explicit project issue.done_states pin is preserved even
            // when it equals the global list: the pin expresses intent and
            // must survive unrelated global changes (DEV-21), so it is
            // never deduplicated into a clear.
            "issue_done_states" => false,
            // Same for a status role pin (DEV-1480, DEV-1482, DEV-1495, DEV-1856).
            "issue_waiting_states" | "issue_blocked_states" | "issue_work_states" | "issue_merging_states" | "issue_review_states" | "issue_wont_do_states" => {
                false
            }
            // Same for the bug types pin (DEV-1875).
            "issue_bug_types" => false,
            // enum list overrides
            "issue_states" => {
                let local: Vec<String> = entries.iter().filter_map(|s| s.parse::<crate::types::TaskStatus>().ok()).map(|e| e.to_string()).collect();
                let global_values: Vec<String> = global.issue_states.values.iter().map(|x| x.to_string()).collect();
                local == global_values
            }
            "issue_types" => {
                let local: Vec<String> = entries.iter().filter_map(|s| s.parse::<crate::types::TaskType>().ok()).map(|e| e.to_string()).collect();
                let global_values: Vec<String> = global.issue_types.values.iter().map(|x| x.to_string()).collect();
                local == global_values
            }
            "issue_priorities" => {
                let local: Vec<String> = entries.iter().filter_map(|s| s.parse::<crate::types::Priority>().ok()).map(|e| e.to_string()).collect();
                let global_values: Vec<String> = global.issue_priorities.values.iter().map(|x| x.to_string()).collect();
                local == global_values
            }
            "tags" => entries == global.tags.values,
            "custom_fields" => entries == global.custom_fields.values,
            // scalar defaults
            "default_priority" => match value_trim.parse::<crate::types::Priority>() {
                Ok(p) => global.default_priority.to_string() == p.to_string(),
                Err(_) => false,
            },
            "default_status" => match value_trim.parse::<crate::types::TaskStatus>() {
                Ok(sv) => global.default_status.as_ref().map(|s| s.to_string()).as_deref() == Some(&sv.to_string()),
                Err(_) => false,
            },
            "default_assignee" => global.default_assignee.as_ref().map(|s| s.to_string()).unwrap_or_default() == value_trim,
            "default_reporter" => global.default_reporter.as_ref().map(|s| s.to_string()).unwrap_or_default() == value_trim,
            "default_tags" => entries == global.default_tags,
            "auto_set_reporter" => parse_bool(value_trim) == Some(global.auto_set_reporter),
            "auto_reciprocal_relationships" => parse_bool(value_trim) == Some(global.auto_reciprocal_relationships),
            "auto_link_mentions" => parse_bool(value_trim) == Some(global.auto_link_mentions),
            "auto_assign_on_status" => parse_bool(value_trim) == Some(global.auto_assign_on_status),
            "scan_signal_words" => entries == global.scan_signal_words,
            "scan_ticket_patterns" => {
                let global_value = global.scan_ticket_patterns.clone().unwrap_or_default();
                entries == global_value
            }
            "scan_enable_ticket_words" => parse_bool(value_trim) == Some(global.scan_enable_ticket_words),
            "scan_enable_mentions" => parse_bool(value_trim) == Some(global.scan_enable_mentions),
            "scan_strip_attributes" => parse_bool(value_trim) == Some(global.scan_strip_attributes),
            "branch_type_aliases" => {
                let local = parse_alias_pairs(value).unwrap_or_default();
                let mut global_value: Vec<(String, String)> = global.branch_type_aliases.iter().map(|(k, v)| (k.to_lowercase(), v.to_string())).collect();
                global_value.sort();
                local == global_value
            }
            "tag_properties" => crate::config::operations::parse_tag_properties(value).is_ok_and(|local| local == global.tag_properties),
            "custom_field_properties" => {
                crate::config::operations::parse_custom_field_properties(value).is_ok_and(|local| local == global.custom_field_properties)
            }
            "branch_status_aliases" => {
                let local = parse_alias_pairs(value).unwrap_or_default();
                let mut global_value: Vec<(String, String)> = global.branch_status_aliases.iter().map(|(k, v)| (k.to_lowercase(), v.to_string())).collect();
                global_value.sort();
                local == global_value
            }
            "branch_priority_aliases" => {
                let local = parse_alias_pairs(value).unwrap_or_default();
                let mut global_value: Vec<(String, String)> = global.branch_priority_aliases.iter().map(|(k, v)| (k.to_lowercase(), v.to_string())).collect();
                global_value.sort();
                local == global_value
            }
            // project_name has no global equivalent
            _ => false,
        }
    }
}

fn strip_auth_profiles(value: &mut serde_json::Value) {
    let serde_json::Value::Object(profiles) = value else {
        return;
    };
    for profile in profiles.values_mut() {
        if let serde_json::Value::Object(profile_map) = profile {
            profile_map.remove("token_env");
            profile_map.remove("email_env");
        }
    }
}

fn redact_config(value: &mut serde_json::Value) {
    let serde_json::Value::Object(map) = value else {
        return;
    };
    let keys = ["agents", "agent_profiles", "agent_profiles_written"];
    if let Some(profiles) = map.get_mut("auth_profiles") {
        strip_auth_profiles(profiles);
    }
    if let Some(sync) = map.get_mut("sync") {
        redact_config(sync);
    }
    for key in keys {
        let Some(serde_json::Value::Object(profiles)) = map.get_mut(key) else {
            continue;
        };
        for profile in profiles.values_mut() {
            if let serde_json::Value::Object(profile_map) = profile {
                profile_map.remove("env");
            }
        }
    }
}

/// Computed completion-policy fields shared by `config show` and
/// `config inspect` (DEV-21): the effective done set (ordered), whether it
/// is explicit or inferred, and the live server-local calendar day. The
/// calendar day is evaluated at response time, never cached in a resolved
/// snapshot.
fn insert_computed_completion_fields(value: &mut serde_json::Value, resolved: &crate::api_types::ResolvedConfigDTO) {
    use crate::services::completion;
    let Some(map) = value.as_object_mut() else {
        return;
    };
    map.insert("effective_done_states".to_string(), serde_json::json!(completion::effective_done_status_values(resolved)));
    map.insert("done_states_mode".to_string(), serde_json::json!(completion::done_states_mode(resolved).as_str()));
    map.insert("task_calendar_day".to_string(), serde_json::json!(completion::local_calendar_day(Timestamp::now())));
    // `agent.models` as jobs resolve it, env overrides applied (DEV-1368).
    if map.contains_key("agent_models") {
        map.insert("agent_models".to_string(), serde_json::json!(resolved.agent().effective_agent_models()));
    }
}

/// The custom fields the web UI offers in its pickers (DEV-485).
fn insert_offered_custom_fields(
    value: &mut serde_json::Value,
    resolved: &crate::config::types::ResolvedConfig,
    resolver: &TasksDirectoryResolver,
    project: Option<&str>,
) {
    let Some(map) = value.as_object_mut() else {
        return;
    };
    let tasks = if resolved.ui_custom_fields_from == CustomFieldsFrom::Config {
        Vec::new()
    } else {
        let storage = crate::storage::manager::Storage::open_read_only(&resolver.path);
        storage.search(&crate::storage::TaskFilter { project: project.map(str::to_string), ..Default::default() })
    };
    let offered = offered_custom_fields(resolved, tasks.iter().map(|(_, task)| &task.custom_fields));
    map.insert("custom_fields_offered".to_string(), serde_json::json!(offered));
}

/// Field names per `ui.custom_fields_from`: the declared ones first, then the
/// ones the tasks use, most used first. Names that differ only in case are one
/// field, as the server matches them; the declared spelling wins, else the
/// most used one.
fn offered_custom_fields<'a>(resolved: &crate::config::types::ResolvedConfig, tasks: impl Iterator<Item = &'a crate::types::CustomFields>) -> Vec<String> {
    let declared: Vec<String> = match resolved.ui_custom_fields_from {
        CustomFieldsFrom::Scanned => Vec::new(),
        CustomFieldsFrom::Config | CustomFieldsFrom::Both => resolved.custom_fields.get_suggestions(),
    };
    let mut offered: Vec<String> = Vec::new();
    for name in declared {
        let name = name.trim();
        if !name.is_empty() && !offered.iter().any(|known| known.eq_ignore_ascii_case(name)) {
            offered.push(name.to_string());
        }
    }
    if resolved.ui_custom_fields_from == CustomFieldsFrom::Config {
        return offered;
    }
    // Lower-cased name -> (count, spelling -> count).
    let mut used: BTreeMap<String, (usize, BTreeMap<String, usize>)> = BTreeMap::new();
    for fields in tasks {
        for (name, value) in fields {
            let name = name.trim();
            if name.is_empty() || custom_field_value_is_empty(value) {
                continue;
            }
            let entry = used.entry(name.to_lowercase()).or_default();
            entry.0 += 1;
            *entry.1.entry(name.to_string()).or_default() += 1;
        }
    }
    let mut scanned: Vec<(usize, String)> = used
        .into_values()
        .filter_map(|(count, spellings)| {
            let spelling = spellings.into_iter().max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))?.0;
            Some((count, spelling))
        })
        .filter(|(_, name)| !offered.iter().any(|known| known.eq_ignore_ascii_case(name)))
        .collect();
    scanned.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    offered.extend(scanned.into_iter().map(|(_, name)| name));
    offered
}

fn custom_field_value_is_empty(value: &crate::types::CustomFieldValue) -> bool {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::Null) => true,
        Ok(serde_json::Value::String(text)) => text.trim().is_empty(),
        Ok(serde_json::Value::Array(items)) => items.is_empty(),
        _ => false,
    }
}

/// The resolved configuration whose completion policy the inspect
/// `effective` view describes: the project-resolved config for a project
/// scope, the resolved global otherwise.
fn resolved_for_computed(
    project_prefix: Option<&str>,
    resolved_global: &crate::config::types::ResolvedConfig,
    mgr: &ConfigManager,
) -> crate::config::types::ResolvedConfig {
    match project_prefix {
        Some(prefix) => mgr.get_project_config(prefix).unwrap_or_else(|_| resolved_global.clone()),
        None => resolved_global.clone(),
    }
}
