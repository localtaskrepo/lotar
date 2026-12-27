//! Interactive wizard for `lotar init`.
//!
//! Runs only when stdin+stdout are TTYs and the caller passed neither `--yes`
//! nor `--project`. It leaves out the scaffolds, priority and assignee that
//! flags or the chosen template already set.

use crate::errors::LoTaRResult;
use std::io::{BufRead, Write};

use super::builder::{InitOverrides, WorkflowPreset};
use super::scaffolds::ScaffoldPlan;
use super::{merge_scaffolds, resolve_template_alias, workflow_names};
use crate::config::types::ResolvedConfig;
use crate::output::OutputRenderer;

/// What init sets up, from flags, defaults and answers.
pub struct WizardOutcome {
    pub project_name: String,
    pub prefix: Option<String>,
    pub workflow: WorkflowPreset,
    pub scaffolds: ScaffoldPlan,
    /// Only what was answered; the flags are not in here.
    pub answers: InitOverrides,
}

pub struct WizardInputs<'a> {
    pub project_name: Option<String>,
    pub prefix: Option<String>,
    /// `--workflow` as given: a preset or a template.
    pub workflow: &'a str,
    pub overrides: &'a InitOverrides,
    /// `--with`, without the scaffolds of the `--workflow` template.
    pub scaffolds: ScaffoldPlan,
}

/// Where the wizard reads answers and shows its questions.
pub struct Terminal<'a> {
    pub input: &'a mut dyn BufRead,
    pub output: &'a mut dyn Write,
}

/// Execute the wizard, filling in any values the caller didn't provide.
/// `preview` resolves the config of a project with this name, workflow and scaffolds.
pub fn run(
    terminal: &mut Terminal,
    inputs: WizardInputs,
    preview: impl Fn(&str, WorkflowPreset, &ScaffoldPlan) -> LoTaRResult<ResolvedConfig>,
    renderer: &OutputRenderer,
) -> LoTaRResult<WizardOutcome> {
    renderer.emit_info("Project init wizard — press Enter to accept the [default].");

    let default_name = inputs.project_name.unwrap_or_else(|| "my-project".to_string());
    let project_name = prompt(terminal, &format!("Project name [{}]", default_name), &default_name)?;

    let default_prefix = inputs.prefix.clone().unwrap_or_else(|| crate::utils::project::generate_project_prefix(&project_name));
    let prefix_raw = prompt(terminal, &format!("Project prefix [{}]", default_prefix), inputs.prefix.as_deref().unwrap_or(""))?;
    // Enter on a derived prefix leaves it derived, so init checks whose it is.
    let prefix = if prefix_raw.is_empty() { None } else { Some(prefix_raw.to_ascii_uppercase()) };

    let names = workflow_names();
    let given = inputs.workflow.trim();
    let default_workflow = names.iter().find(|name| name.eq_ignore_ascii_case(given)).copied().unwrap_or("default");
    let answer = prompt(terminal, &format!("Workflow ({}) [{}]", names.join("/"), default_workflow), default_workflow)?;
    let (workflow, implicit_scaffolds) = resolve_template_alias(&answer)?;

    // Asked before the priority: an agent scaffold brings its own priorities.
    let mut scaffolds = merge_scaffolds(inputs.scaffolds, implicit_scaffolds);
    if scaffolds.is_empty() {
        let raw = prompt(terminal, "Scaffolds to add (comma-separated; e.g. automation,agents,sync:jira) [none]", "")?;
        let tokens: Vec<String> = raw.split(',').map(str::to_string).collect();
        scaffolds = ScaffoldPlan::parse(&tokens)?;
    }

    let mut answers = InitOverrides::default();
    if inputs.overrides.default_priority.is_none() {
        let config = preview(&project_name, workflow, &scaffolds)?;
        let priorities = &config.issue_priorities.values;
        if let Some(default) = config.effective_default_priority() {
            let list = |separator: &str| priorities.iter().map(|p| p.as_str()).collect::<Vec<_>>().join(separator);
            let raw = prompt(terminal, &format!("Default priority ({}) [{}]", list("/"), default), "")?;
            if !raw.is_empty() {
                let known = priorities.iter().find(|p| p.eq_ignore_case(&raw));
                let known = known.ok_or_else(|| format!("Unknown priority '{raw}'. This project has: {}. Nothing was written.", list(", ")))?;
                answers.default_priority = Some(known.clone());
            }
        }
    }

    if inputs.overrides.default_assignee.is_none() {
        let raw = prompt(terminal, "Default assignee (blank to skip, e.g. @me)", "")?;
        if !raw.is_empty() {
            answers.default_assignee = Some(raw);
        }
    }

    Ok(WizardOutcome { project_name, prefix, workflow, scaffolds, answers })
}

/// The trimmed answer to `label`, or `default` for a blank one.
fn prompt(terminal: &mut Terminal, label: &str, default: &str) -> LoTaRResult<String> {
    write!(terminal.output, "{label}: ").and_then(|()| terminal.output.flush()).map_err(|e| format!("write question: {}", e))?;
    let mut buf = String::new();
    terminal.input.read_line(&mut buf).map_err(|e| format!("read stdin: {}", e))?;
    let answer = buf.trim();
    Ok(if answer.is_empty() { default } else { answer }.to_string())
}
