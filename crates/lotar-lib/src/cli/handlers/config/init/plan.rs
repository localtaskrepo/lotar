//! What `lotar init --dry-run` prints: one line per change, or one JSON object.

use serde_json::{Value, json};
use std::path::Path;

use super::scaffolds::{self, AgentsScaffold, ScaffoldPlan, SyncRemote};
use crate::config::types::GlobalConfig;
use crate::output::{OutputFormat, OutputRenderer};

#[derive(Default)]
pub struct InitPlan {
    lines: Vec<String>,
    items: Vec<Value>,
}

impl InitPlan {
    fn push(&mut self, kind: &str, action: &str, path: &Path, line: String) {
        self.lines.push(line);
        self.items.push(json!({ "kind": kind, "action": action, "path": path.display().to_string() }));
    }

    pub fn project_config(&mut self, path: &Path) {
        let (action, note) = if path.exists() { ("overwrite", " (overwritten)") } else { ("create", "") };
        self.push("project_config", action, path, format!("Project config: {}{note}", path.display()));
    }

    /// The global config of a project init, which only fills an empty `default.project`.
    pub fn default_project(&mut self, path: &Path, existing: Option<&GlobalConfig>, prefix: &str) {
        let (action, note) = match existing {
            None => ("create", format!("new, default.project={prefix}")),
            Some(cfg) if cfg.default_project.is_empty() => ("set_default_project", format!("setting default.project={prefix}")),
            Some(cfg) => ("unchanged", format!("unchanged, default.project={}", cfg.default_project)),
        };
        self.push("global_config", action, path, format!("Global config: {} ({note})", path.display()));
    }

    /// The global config of `--global`, which keeps the settings it doesn't change.
    pub fn global_config(&mut self, path: &Path) {
        let (action, note) = if path.exists() { ("update", "updated") } else { ("create", "new") };
        self.push("global_config", action, path, format!("Global config: {} ({note})", path.display()));
    }

    pub fn scaffolds(&mut self, tasks_root: &Path, prefix: Option<&str>, plan: &ScaffoldPlan, force: bool) {
        if let Some(path) = scaffolds::automation_path(tasks_root, prefix, plan) {
            let (action, note) = match (path.exists(), force) {
                (false, _) => ("create", ""),
                (true, true) => ("overwrite", " (overwritten)"),
                (true, false) => ("unchanged", " (unchanged)"),
            };
            self.push("automation", action, &path, format!("Automation scaffold: {}{note}", path.display()));
        }
        let config = scaffolds::config_path(tasks_root, prefix);
        match plan.agents {
            AgentsScaffold::None => {}
            AgentsScaffold::Example => {
                self.push("agents_example", "append", &config, "Agents scaffold (commented): example profile appended to the config".to_string());
            }
            AgentsScaffold::Pipeline | AgentsScaffold::Reviewed | AgentsScaffold::Team => {
                self.push(
                    "agent_template",
                    "merge",
                    &config,
                    "Agent template: statuses, agent profiles and worktree settings merged into the config".to_string(),
                );
            }
        }
        for remote in &plan.sync_remotes {
            let (kind, label) = match remote {
                SyncRemote::Jira => ("sync_jira", "jira"),
                SyncRemote::GitHub => ("sync_github", "github"),
            };
            self.push(kind, "append", &config, format!("Sync scaffold (commented): {label}"));
        }
    }

    pub fn emit(&self, renderer: &OutputRenderer, workflow: &str, prefix: Option<&str>) {
        let message = "Dry run completed. Re-run without --dry-run to apply.";
        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&json!({
                "status": "success",
                "message": message,
                "dry_run": true,
                "workflow": workflow,
                "prefix": prefix,
                "plan": self.items,
            }));
            return;
        }
        match prefix {
            Some(prefix) => renderer.emit_info(format_args!("DRY RUN — workflow '{workflow}', prefix '{prefix}'")),
            None => renderer.emit_info(format_args!("DRY RUN — global workflow '{workflow}'")),
        }
        for line in &self.lines {
            renderer.emit_raw_stdout(format_args!("  • {line}"));
        }
        renderer.emit_success(message);
    }
}
