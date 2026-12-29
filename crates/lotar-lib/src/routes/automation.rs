use super::*;
use crate::services::filter_hints;

/// The project a request names; a blank name is none.
fn named_project(project: Option<&str>) -> Option<&str> {
    project.map(str::trim).filter(|name| !name.is_empty())
}

pub(super) fn register(api_server: &mut ApiServer) {
    api_server.register_read("/api/automation/show", &["project"], |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        // By prefix or full name, as the save below finds it.
        let project =
            named_project(req.query.get("project").map(String::as_str)).map(|name| crate::utils::project::resolve_project_input(name, &resolver.path));
        match AutomationService::inspect(resolver.path.as_path(), project.as_deref()) {
            Ok(val) => {
                let effective_yaml = (val.effective_yaml != val.scope_yaml).then_some(val.effective_yaml);
                data_json(
                    200,
                    &crate::api_types::AutomationInspectResponse {
                        scope: val.scope.as_str().to_string(),
                        source: val.source.as_str().to_string(),
                        scope_exists: val.scope_exists,
                        scope_yaml: val.scope_yaml,
                        effective_yaml,
                        version: val.version,
                    },
                )
            }
            Err(e) => internal_error(e.to_string()),
        }
    });

    // POST /api/automation/set

    api_server.register_handler("POST", "/api/automation/set", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let body: crate::api_types::AutomationSetRequest = match parse_body_or_empty(req) {
            Ok(body) => body,
            Err(response) => return response,
        };
        let Some(yaml) = body.yaml.as_deref() else {
            return bad_request("Missing yaml payload".to_string());
        };
        // Without a project the rules are global, not the default project's.
        let project = match named_project(body.project.as_deref()).map(|name| ConfigService::existing_project(&resolver.path, Some(name))).transpose() {
            Ok(project) => project.flatten(),
            Err(e) => return bad_request(e),
        };
        match AutomationService::set_expecting(resolver.path.as_path(), project.as_deref(), yaml, body.expected_version.as_deref()) {
            Ok(outcome) => data_json(200, &announce_write(&resolver, outcome.updated, &outcome.validation)),
            Err(LoTaRError::Conflict(message)) => conflict(&message),
            Err(e) => bad_request(e.to_string()),
        }
    });

    // POST /api/automation/simulate - Preview what automation rules would do

    api_server.register_handler("POST", "/api/automation/simulate", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let body: crate::api_types::AutomationSimulateRequest = match serde_json::from_slice(&req.body) {
            Ok(b) => b,
            Err(e) => return bad_request(format!("Invalid request: {}", e)),
        };

        let ticket_id = body.ticket_id.trim();
        if ticket_id.is_empty() {
            return bad_request("Missing ticket_id".to_string());
        }

        // Parse the event
        let event: AutomationEvent = match body.event.parse() {
            Ok(e) => e,
            Err(msg) => return bad_request(msg),
        };

        // Load the task
        let storage = crate::storage::manager::Storage::new(&resolver.path);
        let task_before = match crate::services::task_service::TaskService::get(&storage, ticket_id, None) {
            Ok(t) => t,
            Err(e) => return bad_request(format!("Task not found: {}", e)),
        };

        // Simulate automation: the saved rules, or the rule being edited (DEV-241)
        let outcome = match body.rule.as_ref() {
            Some(value) => match serde_json::from_value::<crate::automation::types::AutomationRule>(value.clone()) {
                Ok(rule) => AutomationService::simulate_rule(resolver.path.as_path(), ticket_id, event, &rule),
                Err(e) => return bad_request(format!("Invalid rule: {}", e)),
            },
            None => AutomationService::simulate(resolver.path.as_path(), ticket_id, event),
        };
        match outcome {
            Ok(result) => ok_json(
                200,
                json!({
                    "data": {
                        "matched": result.matched,
                        "rules": result.rules,
                        "actions": result.actions,
                        "task_before": task_before,
                        "task_after": result.task_after,
                        "warnings": result.warnings,
                    }
                }),
            ),
            Err(e) => bad_request(e.to_string()),
        }
    });

    // POST /api/automation/run - run manual (on.manual) actions (DEV-241)
    api_server.register_handler("POST", "/api/automation/run", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let body: crate::api_types::AutomationRunRequest = if req.body.is_empty() {
            Default::default()
        } else {
            match serde_json::from_slice(&req.body) {
                Ok(b) => b,
                Err(e) => return bad_request(format!("Invalid request: {}", e)),
            }
        };
        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        let search = body.query.as_deref().filter(|query| !query.trim().is_empty());
        let query = search.and_then(|search| Some((search, filter_hints::run_query(search, &resolver)?)));
        let check = |tasks: &[_]| match &query {
            Some((search, query)) if !tasks.is_empty() => Ok(filter_hints::refuse_misspelled(search, query, &resolver, |_| {})?),
            _ => Ok(()),
        };
        match AutomationService::run_manual(&mut storage, &body.rules, search, body.dry_run, check) {
            Ok(report) => {
                let entries = report
                    .entries
                    .into_iter()
                    .map(|entry| crate::api_types::AutomationRunEntry {
                        rule: entry.rule,
                        task: entry.task,
                        actions: entry
                            .actions
                            .into_iter()
                            .map(|a| crate::api_types::AutomationSimulatedAction { action: a.action, description: a.description })
                            .collect(),
                        warnings: entry.warnings,
                        error: entry.error,
                    })
                    .collect();
                ok_json(
                    200,
                    json!({"data": crate::api_types::AutomationRunResponse {
                        dry_run: report.dry_run,
                        rules: report.rules,
                        checked: report.checked,
                        entries,
                    }}),
                )
            }
            Err(e) => bad_request(e.to_string()),
        }
    });

    // GET /api/agents/profiles - List available agent profiles
}
