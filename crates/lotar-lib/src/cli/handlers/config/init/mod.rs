//! Orchestrator for `lotar init` / `lotar config init`.

mod builder;
mod plan;
mod scaffolds;
mod wizard;

use crate::errors::LoTaRResult;
use std::fs;
use std::path::Path;

use super::ConfigHandler;
use super::validate::render_finding;
use crate::config::manager::ConfigManager;
use crate::config::types::{GlobalConfig, ProjectConfig, ResolvedConfig};
use crate::config::validation::ConfigValidator;
use crate::config::validation::errors::ValidationResult;
use crate::output::OutputRenderer;
use crate::types::{Priority, TaskStatus, TaskType};
use crate::utils::project::{check_generated_prefix_owner, generate_project_prefix, generate_unique_project_prefix, validate_explicit_prefix};
use crate::workspace::TasksDirectoryResolver;

use builder::{InitOverrides, WorkflowPreset};
use plan::InitPlan;
use scaffolds::{AgentsScaffold, AutomationScaffold, ScaffoldPlan, SyncRemote};
use wizard::{WizardInputs, WizardOutcome};

impl ConfigHandler {
    pub(crate) fn handle_config_init(resolver: &TasksDirectoryResolver, renderer: &OutputRenderer, args: &crate::cli::ConfigInitArgs) -> LoTaRResult<()> {
        let tasks_root = resolver.path.clone();

        // Resolve workflow / template alias → workflow + implicit scaffolds.
        let raw_workflow = args.workflow.as_deref().unwrap_or("default").to_string();
        let (workflow, implicit_scaffolds) = resolve_template_alias(&raw_workflow)?;

        // Parse --with.
        let mut scaffolds = ScaffoldPlan::parse(&args.with)?;
        merge_scaffolds(&mut scaffolds, implicit_scaffolds);

        // Build overrides from flags.
        let mut overrides = parse_overrides(args)?;

        // Global init: minimal prompts, write global config only.
        if args.global {
            return init_global(&tasks_root, renderer, args, workflow, &mut overrides, &scaffolds);
        }

        // Project init: figure out project name + prefix.
        let detected = crate::project::detect_project_name();
        let mut inputs = WizardInputs {
            project_name: args.project.clone(),
            prefix: args.prefix.clone().map(|p| p.to_ascii_uppercase()),
            workflow: Some(workflow),
            overrides: overrides.clone(),
            scaffolds: scaffolds.clone(),
        };

        let outcome = if wizard::should_prompt(args.yes, args.dry_run) && args.project.is_none() && !args.yes {
            wizard::run(inputs, detected.as_deref(), renderer)?
        } else {
            // Non-interactive path: fill defaults where needed.
            if inputs.project_name.is_none() {
                inputs.project_name = detected.clone();
            }
            WizardOutcome {
                project_name: inputs.project_name.clone().unwrap_or_else(|| "default".to_string()),
                prefix: inputs.prefix.clone(),
                workflow: inputs.workflow.unwrap_or(WorkflowPreset::Default),
                overrides: inputs.overrides,
                scaffolds: inputs.scaffolds,
            }
        };

        overrides = outcome.overrides;
        scaffolds = outcome.scaffolds;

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

        validate_init_path(&tasks_root, Some(&prefix))?;
        validate_init_path(&tasks_root, None)?;
        // Fail before creating a project if the global config cannot be preserved.
        let global_config_path = crate::utils::paths::global_config_path(&tasks_root);
        let existing_global = load_existing_global(&global_config_path)?;

        // Build and check the project config; a dry run stops before the first write.
        let mut project_config = builder::build_project_config(&project_name, outcome.workflow, &overrides);
        if let Some(yaml) = scaffolds::agent_template_config(&scaffolds.agents) {
            let template =
                crate::config::normalization::parse_project_from_yaml_str(&project_name, &yaml).map_err(|e| format!("Agent template is invalid: {}", e))?;
            builder::apply_agent_template_project(&mut project_config, template, &overrides);
        }

        // --copy-from: merge non-identity fields from the source project.
        if let Some(source_prefix) = args.copy_from.as_deref() {
            copy_from_project(&tasks_root, source_prefix, &mut project_config)?;
        }

        // Copied or given statuses may lack the ones a template's rules name.
        let named = scaffolds::automation_statuses(&scaffolds.automation);
        let states = if named.is_empty() { Vec::new() } else { builder::effective_states(&project_config, &tasks_root)? };

        check_project_config(&tasks_root, &prefix, &project_config, args.force, renderer)?;

        let writes_automation = if args.dry_run {
            let mut plan = InitPlan::default();
            plan.project_config(&crate::utils::paths::project_config_path(&tasks_root, &prefix));
            plan.default_project(&global_config_path, existing_global.as_ref(), &prefix);
            plan.scaffolds(&tasks_root, Some(&prefix), &scaffolds, args.force);
            plan.emit(renderer, outcome.workflow.label(), Some(&prefix));
            scaffolds::writes_automation(&tasks_root, Some(&prefix), &scaffolds, args.force, renderer)
        } else {
            write_project_config(&tasks_root, &prefix, &project_name, &project_config, renderer)?;
            // Always ensure a global config exists with default.project set.
            ensure_global_config_has_default(&tasks_root, existing_global, &prefix, renderer)?;
            // Scaffolds (project-scoped).
            scaffolds::apply(&tasks_root, Some(&prefix), &scaffolds, args.force, renderer)?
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

fn init_global(
    tasks_root: &Path,
    renderer: &OutputRenderer,
    args: &crate::cli::ConfigInitArgs,
    workflow: WorkflowPreset,
    overrides: &mut InitOverrides,
    scaffolds: &ScaffoldPlan,
) -> LoTaRResult<()> {
    let global_path = crate::utils::paths::global_config_path(tasks_root);
    validate_init_path(tasks_root, None)?;
    let existing = load_existing_global(&global_path)?;

    if global_path.exists() && !args.force {
        return Err(format!("Global config already exists at {}. Use --force to overwrite.", global_path.display()).into());
    }

    let mut cfg = builder::build_global_config(existing, workflow, overrides);
    if let Some(yaml) = scaffolds::agent_template_config(&scaffolds.agents) {
        let template = crate::config::normalization::parse_global_from_yaml_str(&yaml).map_err(|e| format!("Agent template is invalid: {}", e))?;
        builder::apply_agent_template_global(&mut cfg, template, overrides);
    }
    let resolved = crate::config::resolution::preview_base_resolved(&cfg);
    check_global_config(tasks_root, &cfg, &resolved, renderer)?;

    let writes_automation = if args.dry_run {
        let mut plan = InitPlan::default();
        plan.global_config(&global_path);
        plan.scaffolds(tasks_root, None, scaffolds, args.force);
        plan.emit(renderer, workflow.label(), None);
        scaffolds::writes_automation(tasks_root, None, scaffolds, args.force, renderer)
    } else {
        crate::config::operations::overwrite_global_config(tasks_root, &cfg)?;
        renderer.emit_success(format_args!("Global configuration initialized at: {}", global_path.display()));
        scaffolds::apply(tasks_root, None, scaffolds, args.force, renderer)?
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

/// Fails when the project's config can't be written, and shows its warnings.
fn check_project_config(tasks_root: &Path, prefix: &str, cfg: &ProjectConfig, force: bool, renderer: &OutputRenderer) -> LoTaRResult<()> {
    validate_init_path(tasks_root, Some(prefix))?;
    let path = crate::utils::paths::project_config_path(tasks_root, prefix);
    if path.exists() && !force {
        return Err(format!("Project config already exists at {}. Use --force to overwrite.", path.display()).into());
    }
    report_validation(&ConfigValidator::new(tasks_root).validate_project_config(cfg), "project", renderer)
}

/// Shows what `lotar config validate --global` would find in the global config, and fails on errors.
fn check_global_config(tasks_root: &Path, cfg: &GlobalConfig, resolved: &ResolvedConfig, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let validator = ConfigValidator::new(tasks_root);
    let mut result = validator.validate_global_config(cfg);
    result.merge(validator.validate_resolved_config(resolved));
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

fn ensure_global_config_has_default(tasks_root: &Path, existing: Option<GlobalConfig>, prefix: &str, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let path = crate::utils::paths::global_config_path(tasks_root);
    if let Some(mut cfg) = existing {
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
    if !args.states.is_empty() {
        let mut v = Vec::with_capacity(args.states.len());
        for s in &args.states {
            v.push(s.parse::<TaskStatus>().map_err(|e| format!("Invalid status '{}': {}", s, e))?);
        }
        o.states = Some(v);
    }
    if !args.types.is_empty() {
        let mut v = Vec::with_capacity(args.types.len());
        for s in &args.types {
            v.push(s.parse::<TaskType>().map_err(|e| format!("Invalid type '{}': {}", s, e))?);
        }
        o.types = Some(v);
    }
    if !args.priorities.is_empty() {
        let mut v = Vec::with_capacity(args.priorities.len());
        for s in &args.priorities {
            v.push(s.parse::<Priority>().map_err(|e| format!("Invalid priority '{}': {}", s, e))?);
        }
        o.priorities = Some(v);
    }
    if !args.tags.is_empty() {
        o.tags = Some(args.tags.clone());
    }
    Ok(o)
}

/// Translate a raw workflow / template name into a workflow preset plus any
/// implicit scaffolds (agent-pipeline etc.).
fn resolve_template_alias(raw: &str) -> LoTaRResult<(WorkflowPreset, ScaffoldPlan)> {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "default" | "" | "agile" | "kanban" => Ok((WorkflowPreset::parse(&lower).unwrap_or(WorkflowPreset::Default), ScaffoldPlan::default())),
        "agent-pipeline" => {
            Ok((WorkflowPreset::Default, ScaffoldPlan { automation: AutomationScaffold::Pipeline, agents: AgentsScaffold::Pipeline, sync_remotes: vec![] }))
        }
        "agent-reviewed" => {
            Ok((WorkflowPreset::Default, ScaffoldPlan { automation: AutomationScaffold::Reviewed, agents: AgentsScaffold::Reviewed, sync_remotes: vec![] }))
        }
        "agent-team" => {
            Ok((WorkflowPreset::Default, ScaffoldPlan { automation: AutomationScaffold::Team, agents: AgentsScaffold::Team, sync_remotes: vec![] }))
        }
        "jira" => Ok((
            WorkflowPreset::Default,
            ScaffoldPlan { automation: AutomationScaffold::None, agents: AgentsScaffold::None, sync_remotes: vec![SyncRemote::Jira] },
        )),
        "github" => Ok((
            WorkflowPreset::Default,
            ScaffoldPlan { automation: AutomationScaffold::None, agents: AgentsScaffold::None, sync_remotes: vec![SyncRemote::GitHub] },
        )),
        "jira-github" => Ok((
            WorkflowPreset::Default,
            ScaffoldPlan { automation: AutomationScaffold::None, agents: AgentsScaffold::None, sync_remotes: vec![SyncRemote::Jira, SyncRemote::GitHub] },
        )),
        other => Err(format!(
            "Unknown workflow/template '{}'. Supported: default, agile, kanban, agent-pipeline, agent-reviewed, agent-team, jira, github, jira-github.",
            other
        )
        .into()),
    }
}

fn merge_scaffolds(target: &mut ScaffoldPlan, implicit: ScaffoldPlan) {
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
}

fn copy_from_project(tasks_root: &Path, source_prefix: &str, target: &mut ProjectConfig) -> LoTaRResult<()> {
    validate_init_path(tasks_root, Some(source_prefix))?;
    let source_path = crate::utils::paths::project_config_path(tasks_root, source_prefix);
    if !source_path.exists() {
        return Err(format!("Source project '{}' does not exist", source_prefix).into());
    }
    let text = fs::read_to_string(&source_path).map_err(|e| format!("Failed to read {}: {}", source_path.display(), e))?;
    let parsed =
        crate::config::normalization::parse_project_from_yaml_str(&target.project_name, &text).map_err(|e| format!("Failed to parse source config: {}", e))?;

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
