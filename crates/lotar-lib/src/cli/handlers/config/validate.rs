use super::ConfigHandler;
use crate::config::resolution::default_priority_is_set;
use crate::config::unknown_keys::unknown_keys;
use crate::config::validation::errors::ValidationError;
use crate::config::validation::sync_mapping::validate_sync_mappings;
use crate::config::validation::{ConfigValidator, ValidationSeverity};
use crate::errors::LoTaRResult;
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::waiting_filter;
use crate::workspace::TasksDirectoryResolver;
use std::path::Path;

impl ConfigHandler {
    pub(super) fn handle_config_validate(
        resolver: &TasksDirectoryResolver,
        renderer: &OutputRenderer,
        project: Option<&str>,
        global: bool,
        fix: bool,
        errors_only: bool,
    ) -> LoTaRResult<()> {
        let global_config_path = crate::utils::paths::global_config_path(&resolver.path);
        let mut unknown_global_keys = Vec::new();
        let global_config = if global_config_path.exists() {
            match std::fs::read_to_string(&global_config_path) {
                Ok(content) => {
                    unknown_global_keys = unknown_keys(&content, true);
                    crate::config::normalization::parse_global_from_yaml_str(&content)
                        .map_err(|e| format!("Failed to parse global config: {}", e.in_file(&global_config_path)))?
                }
                Err(e) => {
                    return Err(format!("Failed to read global config file: {}", e).into());
                }
            }
        } else {
            crate::config::types::GlobalConfig::default()
        };

        let validator = ConfigValidator::new(&resolver.path);
        let mut all_results = Vec::new();
        let mut hints: Vec<String> = Vec::new();
        let mut has_errors = false;
        // What this run checks, for the closing line.
        let mut checked = Vec::new();

        let resolved_base = match crate::config::resolution::load_and_merge_configs(Some(&resolver.path)) {
            Ok(cfg) => Some(cfg),
            Err(e) => {
                renderer.emit_error(format_args!("Failed to load resolved configuration: {}", e));
                has_errors = true;
                None
            }
        };

        // A home config that does not parse (DEV-883) or can't be read (DEV-1170) is skipped by every load, its agent
        // profiles too.
        match crate::config::persistence::load_home_config() {
            Ok(home) => {
                for issue in validator.validate_global_dirs(&home).warnings {
                    renderer.emit_warning(format_args!("Home config (~/.lotar): {}: {}", issue.field.unwrap_or_default(), issue.message));
                }
                for issue in validator
                    .validate_upload_limit(Some(home.attachments_max_upload_mb))
                    .errors
                    .into_iter()
                    .chain(validator.validate_trusted_services(&home).errors)
                {
                    renderer.emit_error(format_args!("Home config (~/.lotar): {}: {}", issue.field.unwrap_or_default(), issue.message));
                    has_errors = true;
                }
            }
            Err(crate::config::types::ConfigError::ParseError(detail)) => {
                renderer.emit_error(format_args!("Invalid home config: {detail}"));
                has_errors = true;
            }
            Err(crate::config::types::ConfigError::Io(detail)) => {
                renderer.emit_error(format_args!("Can't read home config (~/.lotar): {detail}"));
                has_errors = true;
            }
            _ => {}
        }

        // An instance config that doesn't parse fails writes in this folder (DEV-1303).
        if let Some(Err(err)) = crate::config::instance::layer_config(&resolver.path) {
            match err {
                crate::config::types::ConfigError::Io(detail) => {
                    let path = crate::config::instance::layer_root(&resolver.path).map(|root| crate::utils::paths::global_config_path(&root));
                    let path = path.map(|path| path.display().to_string()).unwrap_or_default();
                    renderer.emit_error(format_args!("Can't read instance config ({path}): {detail}"));
                }
                crate::config::types::ConfigError::ParseError(detail) => renderer.emit_error(format_args!("Invalid instance config: {detail}")),
                other => renderer.emit_error(format_args!("Invalid instance config: {other}")),
            }
            has_errors = true;
        }

        // An `instance` setting that names no tasks folder adds no layer (DEV-1303).
        if let Some((raw, Err(reason))) = crate::config::instance::named_setting(&resolver.path) {
            renderer.emit_warning(format_args!("Setting 'instance: {raw}' is ignored: {reason}"));
        }

        // What keeps a trusted service from proving anything here (DEV-2528).
        for problem in crate::services::trusted_services::problems(&resolver.path) {
            renderer.emit_warning(problem);
        }

        // Instance settings belong in the instance's own tasks folder (DEV-1031).
        if let Ok(home) = crate::config::persistence::load_home_config()
            && let Some(content) = crate::utils::paths::home_config_path().and_then(|path| std::fs::read_to_string(path).ok())
        {
            let served = crate::config::instance::serving(&resolver.path);
            let instance = served.clone().or_else(|| crate::config::instance::layer_root(&resolver.path));
            if instance.is_some() || home.server_serve.is_some() {
                let target = instance.as_deref().unwrap_or(&resolver.path).join("config.yml");
                let own = resolver.path.join("config.yml");
                for key in crate::config::instance::instance_settings_in(&content) {
                    // A folder that only names the instance doesn't take these from it (DEV-1348).
                    if served.is_none() && instance.is_some() && crate::config::instance::is_own_setting(key) {
                        renderer.emit_warning(format_args!("Home config (~/.lotar) sets instance setting '{key}': move it to this folder's {}", own.display()));
                    } else {
                        renderer
                            .emit_warning(format_args!("Home config (~/.lotar) sets instance setting '{key}': move it to the instance's {}", target.display()));
                    }
                }
            }
        }

        if global || project.is_none() {
            renderer.emit_info("Validating global configuration");
            checked.push("the global configuration".to_string());
            let mut result = validator.validate_global_config(&global_config);
            unknown_global_keys.into_iter().for_each(|key| result.add_error(key.into()));
            if let Some(resolved) = resolved_base.as_ref() {
                result.merge(validator.validate_resolved_config(resolved, || default_priority_is_set(&resolver.path, None)));
                result.merge(waiting_filter::validate(resolved, None, &resolver.path));
                hints.extend(wont_do_hint(resolved, &ValidationScope::Global));
                hints.extend(bug_types_hint(resolved, &ValidationScope::Global));
            }

            if result.has_errors() || result.has_warnings() {
                has_errors |= result.has_errors();
                all_results.push((ValidationScope::Global, "Global Config".to_string(), result));
            } else if !has_errors {
                // Not after a home config or resolution error above it (DEV-893).
                renderer.emit_success("Global configuration is valid");
            }
        }

        if let Some(project_name) = project.map(str::to_string) {
            let project_display_name = crate::utils::project::project_display_name_from_config(&resolver.path, &project_name);
            let project_label = crate::utils::project::format_project_label(&project_name, project_display_name.as_deref());
            renderer.emit_info(format_args!("Validating project configuration for '{}'", project_label));
            checked.push(format!("the configuration of project '{project_label}'"));

            let project_config_path = crate::utils::paths::project_config_path(&resolver.path, &project_name);

            if project_config_path.exists() {
                match std::fs::read_to_string(&project_config_path) {
                    Ok(config_content) => match crate::config::normalization::parse_project_from_yaml_str(&project_name, &config_content) {
                        Ok(project_config) => {
                            let result = validator.validate_project_config(&project_config);
                            let prefix = &project_name;
                            let conflict_result = validator.check_prefix_conflicts_for_existing(prefix);

                            let mut combined_result = result;
                            combined_result.merge(conflict_result);
                            unknown_keys(&config_content, false).into_iter().for_each(|key| combined_result.add_error(key.into()));

                            if let Some(base_resolved) = resolved_base.as_ref() {
                                match crate::config::resolution::get_project_config(base_resolved, &project_name, &resolver.path) {
                                    Ok(project_resolved) => {
                                        combined_result.merge(
                                            validator
                                                .validate_resolved_config(&project_resolved, || default_priority_is_set(&resolver.path, Some(&project_name))),
                                        );
                                        combined_result.merge(validate_sync_mappings(&project_resolved));
                                        combined_result.merge(waiting_filter::validate(&project_resolved, Some(&project_name), &resolver.path));
                                        let scope = ValidationScope::Project(project_name.clone());
                                        hints.extend(wont_do_hint(&project_resolved, &scope));
                                        hints.extend(bug_types_hint(&project_resolved, &scope));
                                    }
                                    Err(e) => {
                                        renderer.emit_error(format_args!("Failed to resolve project configuration '{}': {}", project_label, e));
                                        has_errors = true;
                                    }
                                }
                            }

                            if combined_result.has_errors() || combined_result.has_warnings() {
                                has_errors |= combined_result.has_errors();
                                all_results.push((
                                    ValidationScope::Project(project_name.clone()),
                                    format!("Project Config ({})", project_label),
                                    combined_result,
                                ));
                            } else {
                                renderer.emit_success("Project configuration is valid");
                            }
                        }
                        Err(e) => {
                            renderer.emit_error(format_args!("Could not parse project config YAML: {}", e.in_file(&project_config_path)));
                            has_errors = true;
                        }
                    },
                    Err(e) => {
                        renderer.emit_error(format_args!("Could not read project config file: {}", e));
                        has_errors = true;
                    }
                }
            } else {
                renderer.emit_error(format_args!("Project config file not found: {}", project_config_path.display()));
                has_errors = true;
            }
        }

        // The automation rules of the same scopes (DEV-852).
        let mut automation_scopes: Vec<Option<&str>> = Vec::new();
        if global || project.is_none() {
            automation_scopes.push(None);
        }
        if let Some(prefix) = project {
            automation_scopes.push(Some(prefix));
        }
        for automation_scope in automation_scopes {
            let label = automation_scope.map_or_else(|| "Automation (global)".to_string(), |prefix| format!("Automation ({prefix})"));
            match crate::services::automation_service::AutomationService::validate_scope(&resolver.path, automation_scope) {
                Ok(None) => {}
                Ok(Some(result)) if result.has_errors() || result.has_warnings() => {
                    has_errors |= result.has_errors();
                    let scope = automation_scope.map_or(ValidationScope::Global, |prefix| ValidationScope::Project(prefix.to_string()));
                    all_results.push((scope, label, result));
                }
                Ok(Some(_)) => renderer.emit_success(format_args!("{label} rules are valid")),
                Err(e) => {
                    renderer.emit_error(format_args!("{label}: could not read the rules: {e}"));
                    has_errors = true;
                }
            }
        }

        for (scope, label, result) in all_results {
            renderer.emit_info(format_args!("{} Validation Results:", label));

            for error in &result.errors {
                if errors_only && error.severity != ValidationSeverity::Error {
                    continue;
                }
                renderer.emit_raw_stdout(render_finding(renderer, error));
                emit_cli_fix_hint(renderer, &scope, error);
            }

            if !errors_only {
                for warning in &result.warnings {
                    renderer.emit_raw_stdout(render_finding(renderer, warning));
                    emit_cli_fix_hint(renderer, &scope, warning);
                }

                for info in &result.info {
                    renderer.emit_raw_stdout(render_finding(renderer, info));
                }
            }
        }

        if !errors_only {
            for hint in hints {
                renderer.emit_info(hint);
            }
        }

        if has_errors {
            renderer.emit_error("Configuration validation failed with errors");
            emit_unchecked_projects_hint(renderer, &resolver.path, project);

            if fix {
                renderer.emit_warning("Auto-fix functionality not yet implemented");
                renderer.emit_info("Please review the suggestions above and make manual corrections");
            }

            return Err("Configuration validation failed".into());
        } else {
            renderer.emit_success(format_args!("No errors in {}", checked.join(" and ")));
            emit_unchecked_projects_hint(renderer, &resolver.path, project);
        }

        Ok(())
    }
}

#[derive(Clone, Debug)]
enum ValidationScope {
    Global,
    Project(String),
}

impl ValidationScope {
    fn cli_suffix(&self) -> String {
        match self {
            ValidationScope::Global => " --global".to_string(),
            ValidationScope::Project(prefix) => format!(" --project={}", prefix),
        }
    }
}

/// An older config may rely on lotar guessing the won't-do statuses from
/// their names, which it no longer does (DEV-1856): with several done
/// statuses, one may be such a status. Setting the key, also to `[]`, ends it.
fn wont_do_hint(config: &crate::config::types::ResolvedConfig, scope: &ValidationScope) -> Option<String> {
    let done = crate::services::completion::effective_done_status_values(config);
    if config.issue_wont_do_states.is_some() || done.len() < 2 {
        return None;
    }
    Some(format!(
        "issue.wont_do_states is not set, so every done status ({}) counts as completed work and a finding closed in one is filed again. Name the statuses that mean won't do, or [] for none: lotar config set issue.wont_do_states '<STATUS>'{}",
        done.join(", "),
        scope.cli_suffix()
    ))
}

/// An older config may rely on the insights guessing bug types from their
/// names, which they no longer do (DEV-1875): with types besides the built-in
/// ones, one may be such a type. Setting the key, also to `[]`, ends it.
fn bug_types_hint(config: &crate::config::types::ResolvedConfig, scope: &ValidationScope) -> Option<String> {
    let built_in = crate::config::types::GlobalConfig::default().issue_types.values;
    let own: Vec<&str> =
        config.issue_types.values.iter().map(|value| value.as_str()).filter(|value| !built_in.iter().any(|known| known.eq_ignore_case(value))).collect();
    if config.issue_bug_types.is_some() || own.is_empty() {
        return None;
    }
    Some(format!(
        "issue.bug_types is not set, so the insights count only the type {} as a bug, none of {}. Name the types that are bugs, or [] for none: lotar config set issue.bug_types '<TYPE>'{}",
        crate::types::BUG_TYPE,
        own.join(", "),
        scope.cli_suffix()
    ))
}

/// Names the projects with a config that this run left out (DEV-1643), also in JSON: a passed run says nothing about them.
fn emit_unchecked_projects_hint(renderer: &OutputRenderer, tasks_dir: &Path, checked: Option<&str>) {
    // The folder's own spelling: on macOS and Windows `--project=demo` checks DEMO.
    let checked = checked.and_then(|project| crate::utils::project::find_project(project, tasks_dir));
    let mut unchecked: Vec<String> = crate::utils::filesystem::list_visible_subdirs(tasks_dir)
        .into_iter()
        .filter(|(prefix, dir)| {
            crate::storage::safety::is_valid_project_prefix(prefix) && dir.join("config.yml").exists() && checked.as_deref() != Some(prefix.as_str())
        })
        .map(|(prefix, _)| prefix)
        .collect();
    if unchecked.is_empty() {
        return;
    }
    unchecked.sort();
    renderer.emit_notice(format_args!(
        "Not checked: {}. Check one project with `lotar config validate --project=<PREFIX>`, or every project with `lotar verify`",
        unchecked.join(", ")
    ));
}

/// One finding: its text, which starts with its sign, or a JSON line like the other messages of the run.
pub(super) fn render_finding(renderer: &OutputRenderer, finding: &ValidationError) -> String {
    if !matches!(renderer.format, OutputFormat::Json) {
        return finding.to_string();
    }
    let field = finding.field.as_ref().map(|field| format!("{field}: ")).unwrap_or_default();
    let fix = finding.fix_suggestion.as_ref().map(|fix| format!("\nSuggestion: {fix}")).unwrap_or_default();
    let message = format!("{field}{}{fix}", finding.message);
    match finding.severity {
        ValidationSeverity::Error => renderer.render_error(message),
        ValidationSeverity::Warning => renderer.render_warning(message),
        ValidationSeverity::Info => renderer.render_info(message),
    }
}

fn emit_cli_fix_hint(renderer: &OutputRenderer, scope: &ValidationScope, error: &ValidationError) {
    if let Some(hint) = cli_hint_for_field(scope, error) {
        renderer.emit_info(format_args!("Hint: {}", hint));
    }
}

fn cli_hint_for_field(scope: &ValidationScope, error: &ValidationError) -> Option<String> {
    let field = error.field.as_deref()?;
    let scope_flag = scope.cli_suffix();

    match field {
        "custom_field_properties" => Some(format!(
            "Fix the types with `lotar config set custom_field_properties 'affects=version'{flag}` or clear them via `lotar config set custom_field_properties ''{flag}`",
            flag = scope_flag,
        )),
        "tag_properties" => Some(format!(
            "Fix the colours with `lotar config set tag_properties 'ui=#0ea5e9, backend=teal'{flag}` or clear them via `lotar config set tag_properties ''{flag}`",
            flag = scope_flag,
        )),
        "branch_status_aliases" | "branch_type_aliases" | "branch_priority_aliases" => Some(format!(
            "Update {} with `lotar config set {} '<alias:Target,...>'{flag}` or clear it via `lotar config set {} ''{flag}`",
            field,
            field,
            field,
            flag = scope_flag,
        )),
        "default_priority" => Some(format!(
            "Align priorities via `lotar config set issue_priorities '<comma-separated list>'{flag}` or pick a new default with `lotar config set default_priority <value>{flag}`",
            flag = scope_flag,
        )),
        "default_status" => Some(format!(
            "Align states via `lotar config set issue_states '<comma-separated list>'{flag}` or pick a new default with `lotar config set default_status <value>{flag}`",
            flag = scope_flag,
        )),
        _ => None,
    }
}
