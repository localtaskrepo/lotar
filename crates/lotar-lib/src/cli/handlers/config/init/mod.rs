//! Orchestrator for `lotar init` / `lotar config init`.

mod builder;
mod plan;
mod scaffolds;
mod wizard;
#[cfg(test)]
mod wizard_tests;

use crate::errors::{LoTaRError, LoTaRResult};
use std::fs;
use std::io::IsTerminal;
use std::path::Path;

use super::ConfigHandler;
use super::validate::render_finding;
use crate::config::candidate::ConfigScope;
use crate::config::field_kinds;
use crate::config::lock::with_config_lock;
use crate::config::manager::ConfigManager;
use crate::config::resolution::{default_priority_is_set, resolve_project_layers};
use crate::config::types::{ConfigError, GlobalConfig, ProjectConfig, ResolvedConfig};
use crate::config::validation::ConfigValidator;
use crate::config::validation::errors::ValidationResult;
use crate::output::OutputRenderer;
use crate::types::{Priority, TaskStatus, TaskType};
use crate::utils::project::{check_generated_prefix_owner, generate_project_prefix, generate_unique_project_prefix, validate_explicit_prefix};
use crate::workspace::{TasksDirectoryResolver, TasksDirectorySource};

use builder::{InitOverrides, WorkflowPreset};
use plan::InitPlan;
use scaffolds::{AgentsScaffold, AutomationScaffold, ScaffoldPlan, SyncRemote};
use wizard::{Terminal, WizardInputs, WizardOutcome};

impl ConfigHandler {
    pub(crate) fn handle_config_init(resolver: &TasksDirectoryResolver, renderer: &OutputRenderer, args: &crate::cli::ConfigInitArgs) -> LoTaRResult<()> {
        if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
            let mut terminal = Terminal { input: &mut std::io::stdin().lock(), output: &mut std::io::stdout() };
            return Self::init(resolver, renderer, args, Some(&mut terminal));
        }
        Self::init(resolver, renderer, args, None)
    }

    /// Asks for what the flags leave open when there is a `terminal`.
    fn init(
        resolver: &TasksDirectoryResolver,
        renderer: &OutputRenderer,
        args: &crate::cli::ConfigInitArgs,
        terminal: Option<&mut Terminal>,
    ) -> LoTaRResult<()> {
        let tasks_root = resolver.path.clone();
        if matches!(resolver.source, TasksDirectorySource::MainCheckout) {
            return Err(LoTaRError::ValidationError(format!(
                "This git worktree uses the tasks folder of its main checkout: {}. Run init there, or add --tasks-dir <PATH> to set up another folder.",
                tasks_root.display()
            )));
        }

        // Resolve workflow / template alias → template name + workflow + implicit scaffolds.
        let (template, workflow, implicit_scaffolds) = resolve_template_alias(args.workflow.as_deref().unwrap_or("default"))?;

        // Parse --with.
        let with = ScaffoldPlan::parse(&args.with)?;
        let scaffolds = merge_scaffolds(with.clone(), implicit_scaffolds);

        // Build overrides from flags.
        let overrides = parse_overrides(args)?;

        // Global init: minimal prompts, write global config only.
        if args.global {
            return init_global(&tasks_root, renderer, args, template, workflow, &overrides, &scaffolds);
        }

        // Project init: figure out project name + prefix.
        let detected = crate::project::detect_project_name();
        let prefix = args.prefix.as_ref().map(|p| p.to_ascii_uppercase());
        let outcome = if let Some(terminal) = terminal.filter(|_| !args.yes && args.project.is_none()) {
            let inputs = WizardInputs { project_name: detected, prefix, template, overrides: &overrides, scaffolds: with };
            // The config the answers so far lead to, as the new project will resolve it.
            let preview = |project_name: &str, workflow, scaffolds: &ScaffoldPlan| -> LoTaRResult<ResolvedConfig> {
                validate_init_path(&tasks_root, None)?;
                let global = load_existing_global(&crate::utils::paths::global_config_path(&tasks_root))?.unwrap_or_default();
                let project = build_project(&tasks_root, project_name, workflow, &overrides, scaffolds, args.copy_from.as_deref())?;
                Ok(crate::config::resolution::preview_project_resolved(&global, &project))
            };
            wizard::run(terminal, inputs, preview, renderer)?
        } else {
            // Non-interactive path: fill defaults where needed.
            WizardOutcome {
                project_name: args.project.clone().or(detected).unwrap_or_else(|| "default".to_string()),
                prefix,
                template,
                workflow,
                scaffolds,
                answers: InitOverrides::default(),
            }
        };
        let scaffolds = outcome.scaffolds;

        // Resolve final prefix.
        let project_name = outcome.project_name.clone();
        let prefix = match outcome.prefix.clone() {
            Some(p) => {
                // With --force we skip the collision check so an existing project
                // can be reinitialized in place.
                if !args.force {
                    validate_explicit_prefix(&p, &project_name, &tasks_root)?;
                }
                p
            }
            None => {
                // --force reinitializes the project itself, never another one
                // whose name shortens to the same prefix.
                check_generated_prefix_owner(&project_name, &tasks_root)?;
                if args.force { generate_project_prefix(&project_name) } else { generate_unique_project_prefix(&project_name, &tasks_root)? }
            }
        };

        crate::utils::store_folders::check_not_store_folder(&prefix, &tasks_root)?;
        validate_init_path(&tasks_root, Some(&prefix))?;
        validate_init_path(&tasks_root, None)?;
        // Fail before creating a project if the global config cannot be preserved.
        let global_config_path = crate::utils::paths::global_config_path(&tasks_root);
        let existing_global = load_existing_global(&global_config_path)?;

        // Build and check the project config; a dry run stops before the first write.
        let mut project_config = build_project(&tasks_root, &project_name, outcome.workflow, &overrides, &scaffolds, args.copy_from.as_deref())?;
        // An answer beats what --copy-from brought.
        builder::apply_overrides_project(&mut project_config, &outcome.answers);

        // Copied or given statuses may lack the ones a template's rules name.
        let named = scaffolds::automation_statuses(&scaffolds.automation);
        let states = if named.is_empty() { Vec::new() } else { builder::effective_states(&project_config, &tasks_root)? };

        check_project_config(&tasks_root, &prefix, &project_config, args.force, renderer)?;

        let writes_automation = if args.dry_run {
            let mut plan = InitPlan::default();
            plan.project_config(&crate::utils::paths::project_config_path(&tasks_root, &prefix));
            plan.default_project(&global_config_path, existing_global.as_ref(), &prefix);
            plan.scaffolds(&tasks_root, Some(&prefix), &scaffolds, args.force);
            plan.emit(renderer, outcome.template, Some(&prefix));
            scaffolds::writes_automation(&tasks_root, Some(&prefix), &scaffolds, args.force, renderer)
        } else {
            with_config_lock(&tasks_root, &ConfigScope::Project(prefix.clone()), || {
                // Another init may have made it since the check above.
                refuse_existing_project(&crate::utils::paths::project_config_path(&tasks_root, &prefix), args.force)?;
                write_project_config(&tasks_root, &prefix, &project_name, &project_config, renderer)?;
                // Always ensure a global config exists with default.project set.
                ensure_global_config_has_default(&tasks_root, existing_global.as_ref(), &prefix, renderer)?;
                // Scaffolds (project-scoped).
                scaffolds::apply(&tasks_root, Some(&prefix), &scaffolds, args.force, renderer)
            })?
        };
        if writes_automation {
            warn_missing_states(&tasks_root, Some(&prefix), &named, &states, renderer);
        }
        if args.dry_run {
            return Ok(());
        }

        // Invalidate caches so subsequent commands see the fresh config.
        crate::config::resolution::invalidate_config_cache_for(Some(&tasks_root));

        Ok(())
    }
}

/// The new project's config: workflow and flags, then the agent template, then `--copy-from`.
fn build_project(
    tasks_root: &Path,
    project_name: &str,
    workflow: WorkflowPreset,
    overrides: &InitOverrides,
    scaffolds: &ScaffoldPlan,
    copy_from: Option<&str>,
) -> LoTaRResult<ProjectConfig> {
    let mut cfg = builder::build_project_config(project_name, workflow, overrides);
    if let Some(yaml) = scaffolds::agent_template_config(&scaffolds.agents) {
        let template =
            crate::config::normalization::parse_project_from_yaml_str(project_name, &yaml).map_err(|e| format!("Agent template is invalid: {}", e))?;
        builder::apply_agent_template_project(&mut cfg, template, overrides);
    }
    // Merge non-identity fields from the source project.
    if let Some(source_prefix) = copy_from {
        copy_from_project(tasks_root, source_prefix, &mut cfg)?;
    }
    Ok(cfg)
}

fn init_global(
    tasks_root: &Path,
    renderer: &OutputRenderer,
    args: &crate::cli::ConfigInitArgs,
    template: &str,
    workflow: WorkflowPreset,
    overrides: &InitOverrides,
    scaffolds: &ScaffoldPlan,
) -> LoTaRResult<()> {
    let global_path = crate::utils::paths::global_config_path(tasks_root);
    validate_init_path(tasks_root, None)?;
    // Built on what the global config holds now.
    let build = || -> LoTaRResult<GlobalConfig> {
        let existing = load_existing_global(&global_path)?;
        if global_path.exists() && !args.force {
            return Err(format!("Global config already exists at {}. Use --force to overwrite.", global_path.display()).into());
        }
        let mut cfg = builder::build_global_config(existing, workflow, overrides);
        if let Some(yaml) = scaffolds::agent_template_config(&scaffolds.agents) {
            let template = crate::config::normalization::parse_global_from_yaml_str(&yaml).map_err(|e| format!("Agent template is invalid: {}", e))?;
            builder::apply_agent_template_global(&mut cfg, template, overrides);
        }
        Ok(cfg)
    };
    let cfg = build()?;
    let resolved = crate::config::resolution::preview_base_resolved(&cfg);
    check_global_config(tasks_root, &cfg, &resolved, overrides.default_priority.is_some(), renderer)?;

    let writes_automation = if args.dry_run {
        let mut plan = InitPlan::default();
        plan.global_config(&global_path);
        plan.scaffolds(tasks_root, None, scaffolds, args.force);
        plan.emit(renderer, template, None);
        scaffolds::writes_automation(tasks_root, None, scaffolds, args.force, renderer)
    } else {
        with_config_lock(tasks_root, &ConfigScope::Global, || {
            // Another command may have changed it since the check above.
            crate::config::operations::overwrite_global_config(tasks_root, &build()?)?;
            renderer.emit_success(format_args!("Global configuration initialized at: {}", global_path.display()));
            scaffolds::apply(tasks_root, None, scaffolds, args.force, renderer)
        })?
    };
    if writes_automation {
        let named = scaffolds::automation_statuses(&scaffolds.automation);
        warn_missing_states(tasks_root, None, &named, &resolved.issue_states.values, renderer);
    }
    if args.dry_run {
        return Ok(());
    }

    crate::config::resolution::invalidate_config_cache_for(Some(tasks_root));
    Ok(())
}

/// Fails when the project's config can't be written, and shows its warnings, with those
/// `lotar config validate --project` would give for the default status and priority.
fn check_project_config(tasks_root: &Path, prefix: &str, cfg: &ProjectConfig, force: bool, renderer: &OutputRenderer) -> LoTaRResult<()> {
    validate_init_path(tasks_root, Some(prefix))?;
    refuse_existing_project(&crate::utils::paths::project_config_path(tasks_root, prefix), force)?;
    let validator = ConfigValidator::new(tasks_root);
    let mut result = validator.validate_project_config(cfg);
    // The project's own lists are checked above; a default can also miss from an inherited list (DEV-2053).
    let resolved = resolve_project_layers(tasks_root, cfg.clone());
    let inherited = validator.validate_resolved_config(&resolved, || cfg.default_priority.is_some() || default_priority_is_set(tasks_root, None));
    for warning in inherited.warnings {
        let is_default = matches!(warning.field.as_deref(), Some("default_status" | "default_priority"));
        if is_default && !result.warnings.iter().any(|shown| shown.field == warning.field) {
            result.add_error(warning);
        }
    }
    report_validation(&result, "project", renderer)
}

fn refuse_existing_project(path: &Path, force: bool) -> LoTaRResult<()> {
    if path.exists() && !force {
        return Err(format!("Project config already exists at {}. Use --force to overwrite.", path.display()).into());
    }
    Ok(())
}

/// Shows what `lotar config validate --global` would find in the global config, and fails on errors.
/// `sets_priority`: this run names the default priority.
fn check_global_config(tasks_root: &Path, cfg: &GlobalConfig, resolved: &ResolvedConfig, sets_priority: bool, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let validator = ConfigValidator::new(tasks_root);
    let mut result = validator.validate_global_config(cfg);
    result.merge(validator.validate_resolved_config(resolved, || sets_priority || default_priority_is_set(tasks_root, None)));
    report_validation(&result, "global", renderer)
}

fn report_validation(result: &ValidationResult, scope: &str, renderer: &OutputRenderer) -> LoTaRResult<()> {
    for w in &result.warnings {
        renderer.emit_raw_stderr(render_finding(renderer, w));
    }
    if result.has_errors() {
        for e in &result.errors {
            renderer.emit_raw_stderr(render_finding(renderer, e));
        }
        return Err(format!("Generated {scope} configuration failed validation").into());
    }
    Ok(())
}

/// Warns when the rules init writes name statuses that are not in `states`.
fn warn_missing_states(tasks_root: &Path, prefix: Option<&str>, named: &[String], states: &[TaskStatus], renderer: &OutputRenderer) {
    let missing = builder::missing_states(named.iter().map(String::as_str), states);
    if missing.is_empty() {
        return;
    }
    let (path, owner, scope) = match prefix {
        Some(prefix) => (crate::utils::paths::project_automation_path(tasks_root, prefix), "project", format!("--project={prefix}")),
        None => (crate::utils::paths::global_automation_path(tasks_root), "global config", "--global".to_string()),
    };
    renderer.emit_warning(format_args!(
        "The rules in {} name statuses this {owner} doesn't have: {}. Change them to the {owner}'s own statuses, or add these to issue.states, before you assign a ticket to an agent; `lotar config validate {scope}` checks the rules.",
        path.display(),
        missing.join(", "),
    ));
}

fn write_project_config(tasks_root: &Path, prefix: &str, project_name: &str, cfg: &ProjectConfig, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let path = crate::utils::paths::project_config_path(tasks_root, prefix);
    crate::config::operations::overwrite_project_config(tasks_root, prefix, cfg)?;
    renderer.emit_success(format_args!("Project '{}' initialized at: {}", project_name, path.display()));
    Ok(())
}

/// `seen` is the global config as init read it at its start.
fn ensure_global_config_has_default(tasks_root: &Path, seen: Option<&GlobalConfig>, prefix: &str, renderer: &OutputRenderer) -> LoTaRResult<()> {
    if seen.is_some_and(|cfg| !cfg.default_project.is_empty()) {
        return Ok(());
    }
    let path = crate::utils::paths::global_config_path(tasks_root);
    with_config_lock(tasks_root, &ConfigScope::Global, || {
        if let Some(mut cfg) = load_existing_global(&path)? {
            if cfg.default_project.is_empty() {
                cfg.default_project = prefix.to_string();
                ConfigManager::save_global_config(tasks_root, &cfg)?;
                renderer.emit_info(format_args!("Set default_project to '{}' in {}", prefix, path.display()));
            }
            return Ok(());
        }

        let cfg = GlobalConfig { default_project: prefix.to_string(), ..GlobalConfig::default() };
        ConfigManager::save_global_config(tasks_root, &cfg)?;
        renderer.emit_success(format_args!("Global configuration created at: {} (default_project={})", path.display(), prefix));
        Ok(())
    })
}

fn load_existing_global(path: &Path) -> LoTaRResult<Option<GlobalConfig>> {
    if !path.exists() {
        return Ok(None);
    }
    crate::config::persistence::load_global_config(path.parent()).map(Some).map_err(Into::into)
}

// Reject symlinks at and below the selected root, including dangling links.
// Check before any directories are created.
fn validate_init_path(tasks_root: &Path, prefix: Option<&str>) -> LoTaRResult<()> {
    if let Some(prefix) = prefix {
        crate::storage::safety::validate_project_prefix(prefix)?;
    }
    let path = match prefix {
        Some(prefix) => crate::utils::paths::project_config_path(tasks_root, prefix),
        None => crate::utils::paths::global_config_path(tasks_root),
    };
    // macOS commonly exposes /tmp and /var through symlinks, so ancestors above
    // the selected tasks root are resolved normally. The root itself must not link out.
    for candidate in [Some(tasks_root.to_path_buf()), prefix.map(|p| tasks_root.join(p)), Some(path)].into_iter().flatten() {
        match fs::symlink_metadata(&candidate) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!("Config init refuses symlink path: {}", candidate.display()).into());
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Failed to inspect config path: {}", e).into()),
        }
    }
    Ok(())
}

fn parse_overrides(args: &crate::cli::ConfigInitArgs) -> LoTaRResult<InitOverrides> {
    let mut o = InitOverrides { default_assignee: args.default_assignee.clone(), default_reporter: args.default_reporter.clone(), ..InitOverrides::default() };
    if let Some(p) = &args.default_priority {
        o.default_priority = Some(p.parse().map_err(|e| format!("Invalid priority: {}", e))?);
    }
    if let Some(s) = &args.default_status {
        o.default_status = Some(s.parse().map_err(|e| format!("Invalid status: {}", e))?);
    }
    o.states = list_flag(
        "--states",
        &args.states,
        |flag, value| Ok(field_kinds::statuses(flag, value)?.values),
        |s| s.parse::<TaskStatus>().map_err(|e| format!("Invalid status '{}': {}", s, e)),
    )?;
    o.types = list_flag(
        "--types",
        &args.types,
        |flag, value| Ok(field_kinds::types(flag, value)?.values),
        |s| s.parse::<TaskType>().map_err(|e| format!("Invalid type '{}': {}", s, e)),
    )?;
    o.priorities = list_flag(
        "--priorities",
        &args.priorities,
        |flag, value| Ok(field_kinds::priorities(flag, value)?.values),
        |s| s.parse::<Priority>().map_err(|e| format!("Invalid priority '{}': {}", s, e)),
    )?;
    // Blank text leaves the tags unset, as a project's `config set issue.tags ''` does; an empty list allows none.
    for value in args.tags.iter().filter(|value| !value.trim().is_empty()) {
        o.tags.get_or_insert_default().extend(field_kinds::string_list("--tags", value)?.values);
    }
    Ok(o)
}

/// The entries of a status, type or priority flag, which may be given more than once; `None` without it.
/// A value that starts with `[` or `{` is read as `config set` reads a list, which
/// refuses an unreadable one; any other text is split at its commas.
fn list_flag<T>(
    flag: &str,
    values: &[String],
    read_list: impl Fn(&str, &str) -> Result<Vec<T>, ConfigError>,
    read_entry: impl Fn(&str) -> Result<T, String>,
) -> LoTaRResult<Option<Vec<T>>> {
    if values.is_empty() {
        return Ok(None);
    }
    let mut entries = Vec::new();
    for value in values {
        if value.trim_start().starts_with(['[', '{']) {
            entries.extend(read_list(flag, value)?);
        } else {
            for entry in value.split(',') {
                entries.push(read_entry(entry)?);
            }
        }
    }
    Ok(Some(entries))
}

/// Translate a raw workflow / template name into its name as `lotar config templates`
/// lists it, a workflow preset and any implicit scaffolds (agent-pipeline etc.).
fn resolve_template_alias(raw: &str) -> LoTaRResult<(&'static str, WorkflowPreset, ScaffoldPlan)> {
    let agents = |automation, agents| ScaffoldPlan { automation, agents, sync_remotes: vec![] };
    let sync = |sync_remotes| ScaffoldPlan { sync_remotes, ..ScaffoldPlan::default() };
    let lower = raw.trim().to_ascii_lowercase();
    Ok(match lower.as_str() {
        "default" | "" => ("default", WorkflowPreset::Default, ScaffoldPlan::default()),
        "agile" => ("agile", WorkflowPreset::Agile, ScaffoldPlan::default()),
        "kanban" => ("kanban", WorkflowPreset::Kanban, ScaffoldPlan::default()),
        "agent-pipeline" => ("agent-pipeline", WorkflowPreset::Default, agents(AutomationScaffold::Pipeline, AgentsScaffold::Pipeline)),
        "agent-reviewed" => ("agent-reviewed", WorkflowPreset::Default, agents(AutomationScaffold::Reviewed, AgentsScaffold::Reviewed)),
        "agent-team" => ("agent-team", WorkflowPreset::Default, agents(AutomationScaffold::Team, AgentsScaffold::Team)),
        "jira" => ("jira", WorkflowPreset::Default, sync(vec![SyncRemote::Jira])),
        "github" => ("github", WorkflowPreset::Default, sync(vec![SyncRemote::GitHub])),
        "jira-github" => ("jira-github", WorkflowPreset::Default, sync(vec![SyncRemote::Jira, SyncRemote::GitHub])),
        other => return Err(format!("Unknown workflow/template '{other}'. Supported: {}.", workflow_names().join(", ")).into()),
    })
}

/// Every name `--workflow` takes, as `lotar config templates` lists them.
fn workflow_names() -> Vec<&'static str> {
    super::PRESETS.iter().chain(&super::TEMPLATES).map(|(name, _)| *name).collect()
}

/// `--with` plus the scaffolds a template brings; `--with` wins.
fn merge_scaffolds(mut target: ScaffoldPlan, implicit: ScaffoldPlan) -> ScaffoldPlan {
    if matches!(target.automation, AutomationScaffold::None) {
        target.automation = implicit.automation;
    }
    if matches!(target.agents, AgentsScaffold::None) {
        target.agents = implicit.agents;
    }
    for r in implicit.sync_remotes {
        if !target.sync_remotes.contains(&r) {
            target.sync_remotes.push(r);
        }
    }
    target
}

fn copy_from_project(tasks_root: &Path, source_prefix: &str, target: &mut ProjectConfig) -> LoTaRResult<()> {
    validate_init_path(tasks_root, Some(source_prefix))?;
    let source_path = crate::utils::paths::project_config_path(tasks_root, source_prefix);
    if !source_path.exists() {
        return Err(format!("Source project '{}' does not exist", source_prefix).into());
    }
    let text = fs::read_to_string(&source_path).map_err(|e| format!("Failed to read {}: {}", source_path.display(), e))?;
    let parsed = crate::config::normalization::parse_project_from_yaml_str(&target.project_name, &text)
        .map_err(|e| format!("Failed to parse source config: {}", e.in_file(&source_path)))?;

    // Copy everything except identity fields (name, prefix handled by caller).
    builder::copy_statuses(target, &parsed, source_prefix, tasks_root)?;
    builder::copy_types(target, &parsed, source_prefix, tasks_root)?;
    target.issue_priorities = parsed.issue_priorities.clone().or(target.issue_priorities.take());
    builder::copy_named_list(&mut target.tags, &mut target.tag_properties, &parsed.tags, &parsed.tag_properties);
    target.default_assignee = parsed.default_assignee.clone().or(target.default_assignee.take());
    target.default_reporter = parsed.default_reporter.clone().or(target.default_reporter.take());
    target.default_priority = parsed.default_priority.clone().or(target.default_priority.take());
    target.default_status = parsed.default_status.clone().or(target.default_status.take());
    target.default_tags = parsed.default_tags.clone().or(target.default_tags.take());
    target.members = parsed.members.clone().or(target.members.take());
    builder::copy_named_list(&mut target.custom_fields, &mut target.custom_field_properties, &parsed.custom_fields, &parsed.custom_field_properties);
    Ok(())
}
