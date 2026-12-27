use crate::cli::args::{SyncArgs, SyncCheckArgs};
use crate::cli::project::ProjectResolver;
use crate::errors::LoTaRResult;
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::sync_service::{SyncDirection, SyncOptions, SyncService};
use crate::workspace::TasksDirectoryResolver;

pub struct SyncHandler;

impl SyncHandler {
    pub fn execute(
        direction: SyncDirection,
        args: &SyncArgs,
        project: Option<&str>,
        resolver: &TasksDirectoryResolver,
        renderer: &OutputRenderer,
    ) -> LoTaRResult<()> {
        let mut project_resolver = ProjectResolver::new(resolver).map_err(|e| format!("Failed to initialize project resolver: {}", e))?;

        let task_id = args.task_id.as_deref().map(|id| project_resolver.get_full_task_id(id.trim(), project)).transpose()?;
        let project_prefix = if let Some(explicit) = project {
            Some(project_resolver.resolve_project("", Some(explicit)).map_err(|e| format!("Project resolution failed: {}", e))?)
        } else if task_id.is_some() {
            // The task's own project.
            None
        } else {
            let default_project = project_resolver.get_config().default_project.trim().to_string();
            if default_project.is_empty() { None } else { Some(default_project) }
        };

        let options = SyncOptions {
            remote: &args.remote,
            project: project_prefix.as_deref(),
            dry_run: args.dry_run,
            auth_profile: args.auth_profile.as_deref(),
            task_id: task_id.as_deref(),
            ..SyncOptions::default()
        };
        let result = SyncService::run(resolver, direction, options)?;
        // Failed items do not stop the run, but they fail the command so
        // scripts and cron notice (DEV-300).
        let outcome = if result.summary.failed > 0 {
            Err(format!(
                "Sync {} finished with {} failed item(s); see the warnings{}",
                result.direction,
                result.summary.failed,
                if result.report.as_ref().is_some_and(|r| r.stored_path.is_some()) { " and the sync report" } else { "" }
            ))
        } else {
            Ok(())
        };

        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&result);
            return outcome.map_err(Into::into);
        }

        renderer.emit_success(format!("Sync {} complete ({})", result.direction, result.remote));
        if let Some(project) = result.project.as_deref() {
            renderer.emit_info(format!("Project: {}", project));
        }
        renderer.emit_info(format!(
            "Created: {}, Updated: {}, Skipped: {}, Failed: {}",
            result.summary.created, result.summary.updated, result.summary.skipped, result.summary.failed
        ));

        for warning in &result.warnings {
            renderer.emit_warning(warning);
        }
        for note in &result.info {
            renderer.emit_notice(note);
        }

        outcome.map_err(Into::into)
    }

    pub fn check(args: &SyncCheckArgs, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
        let mut project_resolver = ProjectResolver::new(resolver).map_err(|e| format!("Failed to initialize project resolver: {}", e))?;

        let project_prefix = if let Some(explicit) = project {
            Some(project_resolver.resolve_project("", Some(explicit)).map_err(|e| format!("Project resolution failed: {}", e))?)
        } else {
            let default_project = project_resolver.get_config().default_project.trim().to_string();
            if default_project.is_empty() { None } else { Some(default_project) }
        };

        let result = SyncService::validate(resolver, project_prefix.as_deref(), Some(&args.remote), None, args.auth_profile.as_deref())?;

        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&result);
            return Ok(());
        }

        renderer.emit_success(format!("Sync check OK ({} {})", result.provider, result.remote));
        if let Some(project) = result.project.as_deref() {
            renderer.emit_info(format!("Project: {}", project));
        }
        if let Some(repo) = result.repo.as_deref() {
            renderer.emit_info(format!("Repo: {}", repo));
        }
        if let Some(filter) = result.filter.as_deref() {
            renderer.emit_info(format!("Filter: {}", filter));
        }

        for warning in &result.warnings {
            renderer.emit_warning(warning);
        }
        for note in &result.info {
            renderer.emit_notice(note);
        }

        Ok(())
    }
}
