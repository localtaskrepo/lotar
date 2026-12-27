use crate::cli::handlers::{CommandHandler, emit_subcommand_overview};
use crate::cli::{ConfigAction, ConfigNormalizeArgs, ConfigShowArgs, ConfigValidateArgs};
use crate::errors::LoTaRResult;
use crate::output::{OutputFormat, OutputRenderer};
use crate::workspace::TasksDirectoryResolver;

pub struct ConfigHandler;

/// The workflow presets `lotar init --workflow` accepts, each with its description.
const PRESETS: [(&str, &str); 3] = [
    ("default", "Minimal setup; inherits global defaults"),
    ("agile", "Epic/Feature/Bug/Spike/Chore with Verify state"),
    ("kanban", "Flow-based states (Todo/InProgress/Verify/Done)"),
];

/// The templates it accepts too: a preset plus scaffolds.
const TEMPLATES: [(&str, &str); 6] = [
    ("agent-pipeline", "agent statuses, profiles and worktrees + --with=agents:pipeline,automation:pipeline"),
    ("agent-reviewed", "agent statuses, profiles and worktrees + --with=agents:reviewed,automation:reviewed"),
    ("agent-team", "agent statuses, profiles and worktrees + --with=agents:team,automation:team"),
    ("jira", "default workflow + --with=sync:jira"),
    ("github", "default workflow + --with=sync:github"),
    ("jira-github", "default workflow + --with=sync:jira,sync:github"),
];

mod init;
mod normalize;
mod render;
mod set;
mod show;
mod validate;

impl CommandHandler for ConfigHandler {
    type Args = Option<ConfigAction>;
    type Result = LoTaRResult<()>;

    fn execute(args: Self::Args, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Self::Result {
        let Some(action) = args else {
            emit_subcommand_overview(renderer, &["config"]);
            return Ok(());
        };

        match action {
            ConfigAction::Show(ConfigShowArgs { project, explain, full }) => Self::handle_config_show(resolver, renderer, project, explain, full),
            ConfigAction::Set(crate::cli::ConfigSetArgs { field, value, dry_run, force, global }) => {
                Self::handle_config_set(resolver, renderer, &field, &value, dry_run, force, global, project)
            }
            ConfigAction::Init(args) => Self::handle_config_init(resolver, renderer, args.as_ref()),
            ConfigAction::Validate(ConfigValidateArgs { project, global, fix, errors_only }) => {
                Self::handle_config_validate(resolver, renderer, project.as_deref(), global, fix, errors_only)
            }
            ConfigAction::Templates => {
                emit_templates(renderer);
                Ok(())
            }
            ConfigAction::Normalize(ConfigNormalizeArgs { global, project, write }) => {
                Self::handle_config_normalize(resolver, renderer, global, project, write)
            }
        }
    }
}

fn emit_templates(renderer: &OutputRenderer) {
    if matches!(renderer.format, OutputFormat::Json) {
        let entries = |list: &[(&str, &str)]| -> Vec<serde_json::Value> {
            list.iter().map(|(name, description)| serde_json::json!({ "name": name, "description": description })).collect()
        };
        renderer.emit_json(&serde_json::json!({
            "status": "success",
            "presets": entries(&PRESETS),
            "templates": entries(&TEMPLATES),
        }));
        return;
    }
    renderer.emit_success("Available Workflow Presets:");
    for (name, description) in PRESETS {
        renderer.emit_raw_stdout(format_args!("  • {name:<9} - {description}"));
    }
    renderer.emit_raw_stdout("");
    renderer.emit_success("Templates (a preset plus scaffolds):");
    for (name, description) in TEMPLATES {
        renderer.emit_raw_stdout(format_args!("  • {name:<14} - {description}"));
    }
    renderer.emit_info("Use 'lotar init --workflow=<name>' to initialize.");
}
