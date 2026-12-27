use crate::cli::args::{AutomationAction, AutomationRunArgs, AutomationSimulateArgs};
use crate::cli::handlers::selection::{emit_hints, refuse_misspelled};
use crate::errors::LoTaRResult;
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::automation_service::{AutomationEvent, AutomationService};
use crate::services::task_list::{TaskQuery, TaskQueryInput};
use crate::workspace::TasksDirectoryResolver;

pub struct AutomationHandler;

/// `search` with the query [`AutomationService::run_manual`] makes of it.
fn selection_query<'a>(search: &'a str, resolver: &TasksDirectoryResolver) -> Option<(&'a str, TaskQuery)> {
    let config = crate::config::resolution::load_and_merge_configs(Some(&resolver.path)).ok()?;
    let mut input = TaskQueryInput::default();
    input.add_search(&crate::utils::search_syntax::parse(search)).ok()?;
    Some((search, input.resolve(&config, &resolver.path).ok()?))
}

impl AutomationHandler {
    pub fn execute(action: AutomationAction, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
        match action {
            AutomationAction::Simulate(args) => Self::simulate(&args, resolver, renderer),
            AutomationAction::Run(args) => Self::run(&args, project, resolver, renderer),
        }
    }

    /// `lotar automation run` (DEV-241): the way to run automations on a
    /// schedule is to call this from cron or CI.
    fn run(args: &AutomationRunArgs, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        // The global -p scopes the run to one project (DEV-283), as it does
        // for `task archive --select`.
        let scoped = project.map(|p| {
            let prefix = crate::utils::project::resolve_project_input(p, &resolver.path);
            match args.select.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
                Some(query) => format!("project={prefix} {query}"),
                None => format!("project={prefix}"),
            }
        });
        let search = scoped.as_deref().or(args.select.as_deref()).filter(|search| !search.trim().is_empty());
        // A query that can't be resolved fails in the run, with its reason.
        let query = search.and_then(|search| selection_query(search, resolver));
        // Checked on the tickets the rules run on: a second selection could
        // find others.
        let report = AutomationService::run_manual_checked(&mut storage, &args.rules, search, args.dry_run, |tasks| match &query {
            Some((search, query)) if !tasks.is_empty() => refuse_misspelled(search, query, resolver, renderer),
            _ => Ok(()),
        })?;
        let failed = report.entries.iter().filter(|e| e.error.is_some()).count();
        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&serde_json::json!({
                "status": if failed == 0 { "ok" } else { "error" },
                "action": "automation.run",
                "report": report,
            }));
        } else {
            // An epic closed by the run (DEV-1063) is an entry without a rule.
            if report.checked == 0 {
                renderer.emit_info(if search.is_some() { "No ticket matches the selection; nothing to run." } else { "No ticket to check; nothing to run." });
                if let Some((search, query)) = &query {
                    emit_hints(search, true, query, resolver, renderer);
                }
            } else if report.rules.is_empty() && report.entries.is_empty() {
                renderer.emit_info(format_args!("No enabled rule has a manual action (on.manual) or an unblocked one; nothing to run."));
            } else if report.entries.is_empty() {
                renderer.emit_info(format_args!("Checked {} task(s) against {}: none match.", report.checked, report.rules.join(", ")));
            }
            for entry in &report.entries {
                let verb = if report.dry_run { "Would run" } else { "Ran" };
                match &entry.error {
                    Some(error) => renderer.emit_error(format_args!("{} on {} failed: {error}", entry.rule, entry.task)),
                    None => renderer.emit_success(format_args!("{verb} '{}' on {}", entry.rule, entry.task)),
                }
                for action in &entry.actions {
                    renderer.emit_info(format_args!("  {}", action.description));
                }
                for warning in &entry.warnings {
                    renderer.emit_info(format_args!("  note: {warning}"));
                }
            }
        }
        if failed > 0 {
            return Err(format!("{failed} automation action(s) failed").into());
        }
        Ok(())
    }

    fn simulate(args: &AutomationSimulateArgs, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
        let event: AutomationEvent = args.event.parse()?;

        let result = AutomationService::simulate(resolver.path.as_path(), &args.ticket, event)?;
        let project = crate::services::instance_writes::project_of(&resolver.path, &args.ticket);
        let shared_note = AutomationService::shared_rules_note(resolver.path.as_path(), project.as_deref()).ok().flatten();

        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&serde_json::json!({
                "matched": result.matched,
                "rules": result.rules,
                "actions": result.actions,
                "task_after": result.task_after,
                "warnings": result.warnings,
                "shared_rules": shared_note,
            }));
            return Ok(());
        }
        if let Some(note) = &shared_note {
            renderer.emit_info(note);
        }

        if !result.matched {
            renderer.emit_info(format_args!(
                "No automation rules matched ticket {} for event '{}'.",
                crate::storage::moves::current_id(&resolver.path, &args.ticket),
                args.event
            ));
            for warning in &result.warnings {
                renderer.emit_info(format_args!("  note: {warning}"));
            }
            return Ok(());
        }

        for rule in &result.rules {
            renderer.emit_info(format_args!("Rule matched: {}", rule.name));
            if rule.actions.is_empty() {
                renderer.emit_info(format_args!("  No actions defined for this event."));
            }
            for action in &rule.actions {
                renderer.emit_info(format_args!("  {} — {}", action.action, action.description));
            }
            for warning in &rule.warnings {
                renderer.emit_warning(format_args!("{}", warning));
            }
        }

        Ok(())
    }
}
