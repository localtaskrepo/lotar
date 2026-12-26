//! Workflow preset builder for `lotar init`.
//!
//! Produces minimal `ProjectConfig` / `GlobalConfig` values from a workflow
//! preset (`default`, `agile`, `kanban`) and applies user overrides. The
//! canonicalizer in [`crate::config::normalization`] then prunes anything that
//! matches built-in defaults, keeping the written YAML small.

use crate::config::AgentConfigExt;
use crate::config::types::{ConfigurableField, GlobalConfig, ProjectConfig, StringConfigField};
use crate::errors::LoTaRResult;
use crate::types::{BUG_TYPE, Priority, TaskStatus, TaskType};
use std::collections::BTreeMap;
use std::path::Path;

/// Overrides supplied on the CLI (after wizard prompts have filled in gaps).
#[derive(Debug, Default, Clone)]
pub struct InitOverrides {
    pub default_assignee: Option<String>,
    pub default_reporter: Option<String>,
    pub default_priority: Option<Priority>,
    pub default_status: Option<TaskStatus>,
    pub states: Option<Vec<TaskStatus>>,
    pub types: Option<Vec<TaskType>>,
    pub priorities: Option<Vec<Priority>>,
    pub tags: Option<Vec<String>>,
}

/// Build a minimal `ProjectConfig` for the given workflow + overrides.
///
/// "default" returns a config with only the project name set so the written
/// YAML is minimal (the canonicalizer prunes everything that matches the
/// built-in global defaults).
pub fn build_project_config(project_name: &str, workflow: WorkflowPreset, overrides: &InitOverrides) -> ProjectConfig {
    let mut cfg = ProjectConfig::new(project_name.to_string());

    match workflow {
        WorkflowPreset::Default => {
            // Nothing — rely on global defaults.
        }
        WorkflowPreset::Agile => {
            cfg.issue_states = Some(ConfigurableField {
                values: vec![TaskStatus::from("Todo"), TaskStatus::from("InProgress"), TaskStatus::from("Verify"), TaskStatus::from("Done")],
            });
            cfg.issue_types = Some(ConfigurableField {
                values: vec![TaskType::from("Epic"), TaskType::from("Feature"), TaskType::from("Bug"), TaskType::from("Spike"), TaskType::from("Chore")],
            });
            cfg.issue_bug_types = Some(ConfigurableField { values: vec![TaskType::from(BUG_TYPE)] });
            cfg.issue_priorities =
                Some(ConfigurableField { values: vec![Priority::from("Low"), Priority::from("Medium"), Priority::from("High"), Priority::from("Critical")] });
        }
        WorkflowPreset::Kanban => {
            cfg.issue_states = Some(ConfigurableField {
                values: vec![TaskStatus::from("Todo"), TaskStatus::from("InProgress"), TaskStatus::from("Verify"), TaskStatus::from("Done")],
            });
            cfg.issue_types =
                Some(ConfigurableField { values: vec![TaskType::from("Feature"), TaskType::from("Bug"), TaskType::from("Epic"), TaskType::from("Chore")] });
        }
    }

    apply_overrides_project(&mut cfg, overrides);
    cfg
}

/// Build / update a `GlobalConfig` for `--global` init. `default_project` is
/// applied separately by the orchestrator.
pub fn build_global_config(base: Option<GlobalConfig>, workflow: WorkflowPreset, overrides: &InitOverrides) -> GlobalConfig {
    let mut cfg = base.unwrap_or_default();

    match workflow {
        WorkflowPreset::Default => {}
        WorkflowPreset::Agile => {
            cfg.issue_states = ConfigurableField {
                values: vec![TaskStatus::from("Todo"), TaskStatus::from("InProgress"), TaskStatus::from("Verify"), TaskStatus::from("Done")],
            };
            cfg.issue_types = ConfigurableField {
                values: vec![TaskType::from("Epic"), TaskType::from("Feature"), TaskType::from("Bug"), TaskType::from("Spike"), TaskType::from("Chore")],
            };
            cfg.issue_bug_types = Some(ConfigurableField { values: vec![TaskType::from(BUG_TYPE)] });
            cfg.issue_priorities =
                ConfigurableField { values: vec![Priority::from("Low"), Priority::from("Medium"), Priority::from("High"), Priority::from("Critical")] };
        }
        WorkflowPreset::Kanban => {
            cfg.issue_states = ConfigurableField {
                values: vec![TaskStatus::from("Todo"), TaskStatus::from("InProgress"), TaskStatus::from("Verify"), TaskStatus::from("Done")],
            };
            cfg.issue_types =
                ConfigurableField { values: vec![TaskType::from("Feature"), TaskType::from("Bug"), TaskType::from("Epic"), TaskType::from("Chore")] };
            cfg.issue_bug_types = None;
        }
    }

    apply_overrides_global(&mut cfg, overrides);
    cfg
}

/// Merge an agent template's statuses (with their done, waiting, blocked,
/// work, review and merging roles), vocabularies, agent profiles and
/// worktree settings into a project config. Explicit `--states`/`--types`/
/// `--priorities`/`--tags` flags still win.
pub fn apply_agent_template_project(cfg: &mut ProjectConfig, template: ProjectConfig, o: &InitOverrides) {
    let agent = template.agent();
    if agent.agents.is_some() {
        cfg.agent_mut().agents.clone_from(&agent.agents);
    }
    if agent.agent_worktree.is_some() {
        cfg.agent_mut().agent_worktree.clone_from(&agent.agent_worktree);
    }
    if o.states.is_none() && template.issue_states.is_some() {
        replace_statuses(cfg, &template);
    }
    if o.types.is_none() && template.issue_types.is_some() {
        cfg.issue_types = template.issue_types;
        cfg.issue_bug_types = template.issue_bug_types;
    }
    if o.priorities.is_none() && template.issue_priorities.is_some() {
        cfg.issue_priorities = template.issue_priorities;
    }
    if o.tags.is_none() && template.tags.is_some() {
        cfg.tags = template.tags;
    }
}

/// Take the statuses of `from` together with all seven role lists. A role it
/// doesn't set ends up unset: a role list belongs to the statuses it names.
fn replace_statuses(cfg: &mut ProjectConfig, from: &ProjectConfig) {
    cfg.issue_states.clone_from(&from.issue_states);
    for (_, target, source) in status_roles(cfg, from) {
        target.clone_from(source);
    }
}

type StatusList = Option<ConfigurableField<TaskStatus>>;

/// The seven status role lists by config key, of `cfg` and of `from`.
fn status_roles<'a>(cfg: &'a mut ProjectConfig, from: &'a ProjectConfig) -> [(&'static str, &'a mut StatusList, &'a StatusList); 7] {
    [
        ("issue.done_states", &mut cfg.issue_done_states, &from.issue_done_states),
        ("issue.waiting_states", &mut cfg.issue_waiting_states, &from.issue_waiting_states),
        ("issue.blocked_states", &mut cfg.issue_blocked_states, &from.issue_blocked_states),
        ("issue.work_states", &mut cfg.issue_work_states, &from.issue_work_states),
        ("issue.review_states", &mut cfg.issue_review_states, &from.issue_review_states),
        ("issue.merging_states", &mut cfg.issue_merging_states, &from.issue_merging_states),
        ("issue.wont_do_states", &mut cfg.issue_wont_do_states, &from.issue_wont_do_states),
    ]
}

/// `--copy-from`: the source's statuses with their roles. A source without
/// its own statuses only passes on the role lists it sets, and fails when
/// the new project lacks a status they name.
pub fn copy_statuses(cfg: &mut ProjectConfig, source: &ProjectConfig, source_prefix: &str, tasks_root: &Path) -> LoTaRResult<()> {
    if source.issue_states.is_some() {
        replace_statuses(cfg, source);
        return Ok(());
    }
    if status_roles(cfg, source).iter().all(|(_, _, list)| list.is_none()) {
        return Ok(());
    }
    let states = effective_states(cfg, tasks_root)?;
    let mut missing = Vec::new();
    for (key, target, list) in status_roles(cfg, source) {
        let Some(list) = list else {
            continue;
        };
        let unknown = missing_states(list.values.iter().map(TaskStatus::as_str), &states);
        if !unknown.is_empty() {
            missing.push(format!("{key}: {}", unknown.join(", ")));
        }
        *target = Some(list.clone());
    }
    if missing.is_empty() {
        return Ok(());
    }
    Err(format!(
        "Source project '{source_prefix}' gives roles to statuses the new project doesn't have ({}). Nothing was written; name all statuses with --states or pick another --workflow.",
        missing.join("; ")
    )
    .into())
}

/// `--copy-from`: the source's types with its `issue.bug_types` (DEV-1875). A
/// source without its own types only passes on the bug types it sets, and
/// fails when the new project lacks one of them.
pub fn copy_types(cfg: &mut ProjectConfig, source: &ProjectConfig, source_prefix: &str, tasks_root: &Path) -> LoTaRResult<()> {
    if source.issue_types.is_some() {
        cfg.issue_types.clone_from(&source.issue_types);
        cfg.issue_bug_types.clone_from(&source.issue_bug_types);
        return Ok(());
    }
    let Some(bugs) = &source.issue_bug_types else {
        return Ok(());
    };
    let types = match &cfg.issue_types {
        Some(types) => types.values.clone(),
        None => crate::config::resolution::load_and_merge_configs(Some(tasks_root))?.issue_types.values,
    };
    let missing: Vec<&str> = bugs.values.iter().map(TaskType::as_str).filter(|bug| !types.iter().any(|known| known.eq_ignore_case(bug))).collect();
    if !missing.is_empty() {
        return Err(format!(
            "Source project '{source_prefix}' counts types as bugs that the new project doesn't have (issue.bug_types: {}). Nothing was written; name all types with --types or pick another --workflow.",
            missing.join(", ")
        )
        .into());
    }
    cfg.issue_bug_types = Some(bugs.clone());
    Ok(())
}

/// `--copy-from`: the source's tags or custom fields with their properties
/// (DEV-1905). A source without its own list only passes on the properties of
/// names the new project's list allows.
pub fn copy_named_list<P: Clone>(
    list: &mut Option<StringConfigField>,
    properties: &mut Option<BTreeMap<String, P>>,
    source_list: &Option<StringConfigField>,
    source_properties: &Option<BTreeMap<String, P>>,
) {
    if source_list.is_some() {
        list.clone_from(source_list);
        properties.clone_from(source_properties);
        return;
    }
    let Some(source_properties) = source_properties else {
        return;
    };
    let allowed = |name: &str| list.as_ref().is_none_or(|list| list.has_wildcard() || list.values.iter().any(|known| known.eq_ignore_ascii_case(name)));
    let copied = source_properties.iter().filter(|(name, _)| allowed(name)).map(|(name, props)| (name.clone(), props.clone()));
    properties.get_or_insert_default().extend(copied);
}

/// The statuses a project with this config has: its own, else the inherited ones.
pub fn effective_states(cfg: &ProjectConfig, tasks_root: &Path) -> LoTaRResult<Vec<TaskStatus>> {
    if let Some(states) = &cfg.issue_states {
        return Ok(states.values.clone());
    }
    Ok(crate::config::resolution::load_and_merge_configs(Some(tasks_root))?.issue_states.values)
}

/// The names that are not in `states`, each once, in order.
pub fn missing_states<'a>(names: impl Iterator<Item = &'a str>, states: &[TaskStatus]) -> Vec<&'a str> {
    let mut missing: Vec<&str> = Vec::new();
    for name in names {
        if !states.iter().any(|state| state.eq_ignore_case(name)) && !missing.contains(&name) {
            missing.push(name);
        }
    }
    missing
}

/// Global-config counterpart of [`apply_agent_template_project`].
pub fn apply_agent_template_global(cfg: &mut GlobalConfig, template: GlobalConfig, o: &InitOverrides) {
    cfg.agent_mut().agents.clone_from(&template.agent().agents);
    cfg.agent_mut().agent_worktree.clone_from(&template.agent().agent_worktree);
    if o.states.is_none() {
        cfg.issue_states = template.issue_states;
        cfg.issue_done_states = template.issue_done_states;
        cfg.issue_waiting_states = template.issue_waiting_states;
        cfg.issue_blocked_states = template.issue_blocked_states;
        cfg.issue_work_states = template.issue_work_states;
        cfg.issue_review_states = template.issue_review_states;
        cfg.issue_merging_states = template.issue_merging_states;
        cfg.issue_wont_do_states = template.issue_wont_do_states;
    }
    if o.types.is_none() {
        cfg.issue_types = template.issue_types;
        cfg.issue_bug_types = template.issue_bug_types;
    }
    if o.priorities.is_none() {
        cfg.issue_priorities = template.issue_priorities;
    }
    if o.tags.is_none() {
        cfg.tags = template.tags;
    }
}

fn apply_overrides_project(cfg: &mut ProjectConfig, o: &InitOverrides) {
    if let Some(v) = &o.default_assignee {
        cfg.default_assignee = Some(v.clone());
    }
    if let Some(v) = &o.default_reporter {
        cfg.default_reporter = Some(v.clone());
    }
    if let Some(v) = &o.default_priority {
        cfg.default_priority = Some(v.clone());
    }
    if let Some(v) = &o.default_status {
        cfg.default_status = Some(v.clone());
    }
    if let Some(v) = &o.states {
        cfg.issue_states = Some(ConfigurableField { values: v.clone() });
    }
    if let Some(v) = &o.types {
        cfg.issue_types = Some(ConfigurableField { values: v.clone() });
        // A role list belongs to the types it names.
        cfg.issue_bug_types = None;
    }
    if let Some(v) = &o.priorities {
        cfg.issue_priorities = Some(ConfigurableField { values: v.clone() });
    }
    if let Some(v) = &o.tags {
        cfg.tags = Some(StringConfigField { values: v.clone() });
    }
}

fn apply_overrides_global(cfg: &mut GlobalConfig, o: &InitOverrides) {
    if let Some(v) = &o.default_assignee {
        cfg.default_assignee = Some(v.clone());
    }
    if let Some(v) = &o.default_reporter {
        cfg.default_reporter = Some(v.clone());
    }
    if let Some(v) = &o.default_priority {
        cfg.default_priority = v.clone();
    }
    if let Some(v) = &o.default_status {
        cfg.default_status = Some(v.clone());
    }
    if let Some(v) = &o.states {
        cfg.issue_states = ConfigurableField { values: v.clone() };
    }
    if let Some(v) = &o.types {
        cfg.issue_types = ConfigurableField { values: v.clone() };
        // A role list belongs to the types it names.
        cfg.issue_bug_types = None;
    }
    if let Some(v) = &o.priorities {
        cfg.issue_priorities = ConfigurableField { values: v.clone() };
    }
    if let Some(v) = &o.tags {
        cfg.tags = StringConfigField { values: v.clone() };
    }
}

/// Built-in workflow presets supported by `lotar init`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkflowPreset {
    Default,
    Agile,
    Kanban,
}

impl WorkflowPreset {
    pub fn parse(value: &str) -> LoTaRResult<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "default" | "" => Ok(Self::Default),
            "agile" => Ok(Self::Agile),
            "kanban" => Ok(Self::Kanban),
            other => Err(format!("Unknown workflow preset '{}'. Expected: default, agile, kanban.", other).into()),
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Agile => "agile",
            Self::Kanban => "kanban",
        }
    }
}
